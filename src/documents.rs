use std::io::{Cursor, Read as ReadBytes};

use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::providers::ImagePart;
use crate::store::{self, Store};

pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_CHARS: usize = 100_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attachment {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Extracted {
    Text(String),
    Image { note: String, part: ImagePart },
}

pub fn known(name: &str) -> bool {
    kind_of(name).is_some()
}

pub fn accept(name: &str, len: u64) -> Result<(), String> {
    if kind_of(name).is_none() {
        return Err("只能添加 png、jpg、gif、webp、pdf、docx、txt、md、csv、json".into());
    }
    if len > MAX_BYTES {
        return Err("文件不能超过 8MB".into());
    }
    Ok(())
}

pub fn put(store: &Store, dir: &str, name: &str, bytes: &[u8]) -> Result<Attachment, String> {
    accept(name, bytes.len() as u64)?;
    let id = store::new_id();
    store.write_file(&format!("{dir}/{id}"), bytes)?;
    Ok(Attachment { id, name: name.to_string() })
}

pub fn load(store: &Store, dir: &str, id: &str) -> Result<Vec<u8>, String> {
    if !store::is_safe_id(id) {
        return Err("非法文件编号".into());
    }
    store.read_file(&format!("{dir}/{id}"))
}

pub fn bot_dir(id: &str) -> Result<String, String> {
    if !store::is_safe_id(id) {
        return Err("非法 Bot 编号".into());
    }
    Ok(format!("attachments/{id}"))
}

pub fn group_dir(id: &str) -> Result<String, String> {
    if !store::is_safe_id(id) {
        return Err("非法群组编号".into());
    }
    Ok(format!("group-attachments/{id}"))
}

pub fn present(content: &str, names: &[String], files: &[(&str, &[u8])], latest: bool) -> (String, Vec<ImagePart>) {
    let mut text = content.trim_end().to_string();
    if !latest {
        for name in names {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&format!("当时附了文件 {name}"));
        }
        return (text, Vec::new());
    }
    let mut images = Vec::new();
    for (name, bytes) in files {
        match read_known(name, bytes) {
            Ok(Extracted::Image { part, .. }) => images.push(part),
            Ok(Extracted::Text(body)) => append_file(&mut text, name, &body),
            Err(err) => append_file(&mut text, name, &err),
        }
    }
    (text, images)
}

pub fn read_known(name: &str, bytes: &[u8]) -> Result<Extracted, String> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err("文件不能超过 8MB".into());
    }
    match kind_of(name) {
        Some(Kind::Image) => shrink_image(name, bytes),
        Some(Kind::Pdf) => Ok(Extracted::Text(clip_text(&pdf_text(bytes)?))),
        Some(Kind::Docx) => Ok(Extracted::Text(clip_text(&docx_text(bytes)?))),
        Some(Kind::Plain) => Ok(Extracted::Text(clip_text(&String::from_utf8_lossy(bytes)))),
        None => Err("这个文件没有可提取的文字".into()),
    }
}

fn kind_of(name: &str) -> Option<Kind> {
    let lower = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match lower.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => Some(Kind::Image),
        "pdf" => Some(Kind::Pdf),
        "docx" => Some(Kind::Docx),
        "txt" | "md" | "csv" | "json" => Some(Kind::Plain),
        _ => None,
    }
}

enum Kind {
    Image,
    Pdf,
    Docx,
    Plain,
}

fn append_file(text: &mut String, name: &str, body: &str) {
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    let body = if body.trim().is_empty() { "这个文件没有可提取的文字" } else { body };
    text.push_str(&format!("【文件 {name}】\n{body}"));
}

fn clip_text(text: &str) -> String {
    if text.chars().count() <= MAX_CHARS {
        return text.to_string();
    }
    let body: String = text.chars().take(MAX_CHARS).collect();
    format!("{body}\n（只读取前 10 万字）")
}

fn shrink_image(name: &str, bytes: &[u8]) -> Result<Extracted, String> {
    let image = image::load_from_memory(bytes).map_err(|_| format!("无法读取图片 {name}"))?;
    let width = image.width();
    let height = image.height();
    let longest = width.max(height).max(1);
    let image = if longest > 1280 {
        let scale = 1280.0 / longest as f32;
        image.resize(
            ((width as f32) * scale).round().max(1.0) as u32,
            ((height as f32) * scale).round().max(1.0) as u32,
            image::imageops::FilterType::Triangle,
        )
    } else {
        image
    };
    let lower = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let (media_type, format) = if lower == "jpg" || lower == "jpeg" {
        ("image/jpeg", image::ImageFormat::Jpeg)
    } else if lower == "webp" {
        ("image/webp", image::ImageFormat::WebP)
    } else if lower == "gif" {
        ("image/gif", image::ImageFormat::Gif)
    } else {
        ("image/png", image::ImageFormat::Png)
    };
    let mut encoded = Vec::new();
    image.write_to(&mut Cursor::new(&mut encoded), format).map_err(|_| format!("无法读取图片 {name}"))?;
    let note = format!("这是图片：{name}，宽 {width}，高 {height}");
    Ok(Extracted::Image {
        note,
        part: ImagePart {
            media_type: media_type.to_string(),
            data: base64::engine::general_purpose::STANDARD.encode(encoded),
        },
    })
}

fn pdf_text(bytes: &[u8]) -> Result<String, String> {
    let doc = lopdf::Document::load_mem(bytes).map_err(|_| "无法读取 PDF".to_string())?;
    let pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    if pages.is_empty() {
        return Ok(String::new());
    }
    doc.extract_text(&pages).map_err(|_| "无法读取 PDF".to_string())
}

fn docx_text(bytes: &[u8]) -> Result<String, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| "无法读取 docx".to_string())?;
    let mut file = archive.by_name("word/document.xml").map_err(|_| "无法读取 docx".to_string())?;
    let mut xml = String::new();
    file.read_to_string(&mut xml).map_err(|_| "无法读取 docx".to_string())?;
    Ok(xml_text(&xml))
}

fn xml_text(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start + 1..start + end];
        let name = tag.trim_start_matches('/').split_whitespace().next().unwrap_or("");
        if name == "w:p" && tag.starts_with('/') {
            out.push('\n');
        }
        rest = &rest[start + end + 1..];
    }
    out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'")
}

pub fn html_to_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut index = 0;
    let bytes = html.as_bytes();
    while index < bytes.len() {
        if bytes[index] == b'<' {
            let rest = &lower[index..];
            if rest.starts_with("<script") {
                index = skip_until(&lower, index, "</script>");
                continue;
            }
            if rest.starts_with("<style") {
                index = skip_until(&lower, index, "</style>");
                continue;
            }
            if let Some(end) = html[index..].find('>') {
                let tag = &lower[index + 1..index + end];
                let name = tag.trim_start_matches('/').split_whitespace().next().unwrap_or("");
                if matches!(name, "p" | "div" | "br" | "li" | "tr" | "h1" | "h2" | "h3") {
                    out.push('\n');
                }
                index += end + 1;
                continue;
            }
        }
        let ch = html[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    let mut collapsed = String::new();
    let mut blank = false;
    for line in decoded.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            if !blank && !collapsed.is_empty() {
                collapsed.push('\n');
            }
            blank = true;
            continue;
        }
        if !collapsed.is_empty() && !collapsed.ends_with('\n') {
            collapsed.push('\n');
        }
        collapsed.push_str(&line);
        blank = false;
    }
    collapsed.trim().to_string()
}

fn skip_until(lower: &str, from: usize, marker: &str) -> usize {
    lower[from..].find(marker).map(|pos| from + pos + marker.len()).unwrap_or(lower.len())
}
