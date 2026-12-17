use serde_json::{json, Value};

use crate::http_client::HttpRequest;
use crate::providers::{self, Provider};

pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

struct Vendor {
    kind: &'static str,
    name: &'static str,
    base: &'static str,
    build: fn(&Provider, &str) -> Result<HttpRequest, String>,
    hits: fn(&Value) -> Vec<Hit>,
}

const VENDORS: &[Vendor] = &[
    Vendor { kind: "brave", name: "Brave Search", base: "https://api.search.brave.com", build: brave_request, hits: brave_hits },
    Vendor { kind: "tavily", name: "Tavily", base: "https://api.tavily.com", build: tavily_request, hits: tavily_hits },
    Vendor { kind: "searxng", name: "SearXNG", base: "http://127.0.0.1:8080", build: searxng_request, hits: searxng_hits },
];

pub fn is_kind(kind: &str) -> bool {
    vendor(kind).is_some()
}

pub fn kinds() -> Vec<&'static str> {
    VENDORS.iter().map(|item| item.kind).collect()
}

pub fn label(kind: &str) -> Option<&'static str> {
    vendor(kind).map(|item| item.name)
}

pub fn base_of(kind: &str) -> Option<&'static str> {
    vendor(kind).map(|item| item.base)
}

pub fn presets() -> Vec<(&'static str, &'static str, &'static str)> {
    VENDORS.iter().map(|item| (item.name, item.kind, item.base)).collect()
}

pub fn query<F>(provider: &Provider, text: &str, mut transport: F) -> Result<String, String>
where
    F: FnMut(&HttpRequest) -> Result<crate::http_client::HttpResponse, String>,
{
    let text = text.trim();
    if text.is_empty() {
        return Err("请填写搜索词".into());
    }
    if text.chars().count() > 400 {
        return Err("搜索词过长".into());
    }
    let vendor = vendor(&provider.kind).ok_or("不支持的搜索接口")?;
    let request = (vendor.build)(provider, text)?;
    let response = transport(&request).map_err(|err| format!("搜索失败：{err}"))?;
    let hits = parse(vendor, response.status, &response.body)?;
    Ok(format_hits(&hits))
}

pub fn probe<F>(provider: &Provider, transport: F) -> Result<(), String>
where
    F: FnOnce(&HttpRequest) -> Result<crate::http_client::HttpResponse, String>,
{
    let vendor = vendor(&provider.kind).ok_or("不支持的搜索接口")?;
    let request = (vendor.build)(provider, "test")?;
    let response = transport(&request)?;
    let _ = parse(vendor, response.status, &response.body)?;
    Ok(())
}

pub fn fetch<F>(raw: &str, mut transport: F) -> Result<String, String>
where
    F: FnMut(&HttpRequest) -> Result<crate::http_client::HttpResponse, String>,
{
    let raw = raw.trim();
    let url = url::Url::parse(raw).map_err(|_| "只接受 http 和 https".to_string())?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("只接受 http 和 https".into());
    }
    let request = HttpRequest {
        method: "GET".into(),
        url: url.to_string(),
        headers: Vec::new(),
        body: None,
        timeout_secs: 20,
        max_bytes: 2 * 1024 * 1024,
        redirects: 3,
    };
    let response = transport(&request).map_err(|err| format!("打开网页失败：{err}"))?;
    if !(200..300).contains(&response.status) {
        return Err(format!("打开网页失败（{}）", response.status));
    }
    let kind = response.content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let text = match kind.as_str() {
        "text/html" => crate::documents::html_to_text(&response.body),
        "text/plain" | "application/json" | "application/xml" => response.body.clone(),
        _ => return Err("这个地址不是文本".into()),
    };
    Ok(clip(&text))
}

fn parse(vendor: &Vendor, status: u16, body: &str) -> Result<Vec<Hit>, String> {
    if !(200..300).contains(&status) {
        return Err(providers::explain_status(status, body));
    }
    let value: Value = serde_json::from_str(body).map_err(|_| "搜索结果不是 JSON".to_string())?;
    let mut hits = (vendor.hits)(&value);
    hits.truncate(5);
    Ok(hits)
}

fn format_hits(hits: &[Hit]) -> String {
    if hits.is_empty() {
        return "没有搜索结果".into();
    }
    let mut lines = Vec::new();
    for (index, hit) in hits.iter().enumerate() {
        lines.push(format!("{}. {}\n   {}\n   {}", index + 1, hit.title, hit.url, hit.snippet));
    }
    lines.join("\n")
}

fn clip(text: &str) -> String {
    if text.chars().count() <= 100_000 {
        return text.to_string();
    }
    let body: String = text.chars().take(100_000).collect();
    format!("{body}\n（只读取前 10 万字）")
}

fn vendor(kind: &str) -> Option<&'static Vendor> {
    VENDORS.iter().find(|item| item.kind == kind)
}

fn brave_request(provider: &Provider, query: &str) -> Result<HttpRequest, String> {
    let url = format!("{}/res/v1/web/search?q={}", trim_base(&provider.base_url), escape(query));
    let mut headers = Vec::new();
    if !provider.api_key.is_empty() {
        headers.push(("X-Subscription-Token".into(), provider.api_key.clone()));
    }
    Ok(get(url, headers, providers::CHAT_TIMEOUT_SECS))
}

fn tavily_request(provider: &Provider, query: &str) -> Result<HttpRequest, String> {
    let url = format!("{}/search", trim_base(&provider.base_url));
    let body = json!({"api_key": provider.api_key, "query": query, "max_results": 5}).to_string();
    Ok(HttpRequest {
        method: "POST".into(),
        url,
        headers: vec![("content-type".into(), "application/json".into())],
        body: Some(body),
        timeout_secs: providers::CHAT_TIMEOUT_SECS,
        max_bytes: 0,
        redirects: 0,
    })
}

fn searxng_request(provider: &Provider, query: &str) -> Result<HttpRequest, String> {
    let mut url = format!("{}/search?q={}&format=json", trim_base(&provider.base_url), escape(query));
    if !provider.api_key.is_empty() {
        url.push_str("&key=");
        url.push_str(&escape(&provider.api_key));
    }
    Ok(get(url, Vec::new(), providers::CHAT_TIMEOUT_SECS))
}

fn brave_hits(value: &Value) -> Vec<Hit> {
    listed(value.pointer("/web/results"), "description")
}

fn tavily_hits(value: &Value) -> Vec<Hit> {
    listed(value.get("results"), "content")
}

fn searxng_hits(value: &Value) -> Vec<Hit> {
    listed(value.get("results"), "content")
}

fn listed(node: Option<&Value>, snippet: &str) -> Vec<Hit> {
    let Some(Value::Array(items)) = node else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let title = item.get("title").and_then(|value| value.as_str()).unwrap_or("").trim();
            let url = item.get("url").and_then(|value| value.as_str()).unwrap_or("").trim();
            if title.is_empty() && url.is_empty() {
                return None;
            }
            Some(Hit {
                title: title.to_string(),
                url: url.to_string(),
                snippet: item.get(snippet).and_then(|value| value.as_str()).unwrap_or("").trim().to_string(),
            })
        })
        .collect()
}

fn get(url: String, headers: Vec<(String, String)>, timeout_secs: u64) -> HttpRequest {
    HttpRequest { method: "GET".into(), url, headers, body: None, timeout_secs, max_bytes: 0, redirects: 0 }
}

fn trim_base(base: &str) -> String {
    base.trim().trim_end_matches('/').to_string()
}

fn escape(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}
