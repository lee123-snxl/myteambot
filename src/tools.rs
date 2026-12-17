use serde_json::{json, Value};

use crate::documents::{self, Extracted};
use crate::folder;
use crate::http_client::{HttpRequest, HttpResponse};
use crate::providers::{self, ModelReply, Provider, ToolCall, ToolSpec, Turn};
use crate::usage::Usage;

pub const MAX_ROUNDS: usize = 8;
pub const MAX_CALLS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permit {
    Allow,
    Deny,
    Timeout,
}

#[derive(Debug)]
pub struct Session {
    pub root: String,
    pub search: Option<Provider>,
    pub terminal: String,
    pub mcp: bool,
    pub mcp_tools: Vec<crate::mcp::Exposed>,
    pub note: String,
}

struct Done {
    text: String,
    images: Vec<providers::ImagePart>,
}

pub fn run<F, S, C>(
    provider: &Provider,
    system: &str,
    mut turns: Vec<Turn>,
    session: &Session,
    mut transport: F,
    mut status: S,
    mut confirm: C,
) -> Result<(String, Usage), String>
where
    F: FnMut(&HttpRequest) -> Result<HttpResponse, String>,
    S: FnMut(&str),
    C: FnMut(&str) -> Permit,
{
    let specs = definitions(session);
    let mut spent = Usage::default();
    for round in 1..=MAX_ROUNDS {
        status("正在回复…");
        let request = providers::build_chat_with(provider, system, &turns, &specs)?;
        let response = match transport(&request) {
            Ok(response) => response,
            Err(err) if round > 1 && last_tool_has_image(&turns) && err.contains("400") => {
                strip_tool_images(&mut turns);
                continue;
            }
            Err(err) => return Err(err),
        };
        let reply = match providers::parse_model_reply(&provider.kind, response.status, &response.body) {
            Ok(reply) => reply,
            Err(err) if response.status == 400 && last_tool_has_image(&turns) => {
                strip_tool_images(&mut turns);
                let _ = err;
                continue;
            }
            Err(err) => return Err(err),
        };
        spent.add(crate::usage::from_chat(&provider.kind, &response.body));
        if reply.calls.is_empty() {
            if session.root.trim().is_empty() {
                let text = reply.text.trim();
                if text.is_empty() {
                    return Err("模型没有返回文本".into());
                }
                return Ok((text.to_string(), spent));
            }
            match folder::round(&session.root, &reply.text)? {
                folder::Round::Done(answer) => {
                    if answer.trim().is_empty() {
                        return Err("模型没有返回文本".into());
                    }
                    return Ok((answer, spent));
                }
                folder::Round::Continue(note) => {
                    if round == MAX_ROUNDS {
                        return Err("工具调用次数过多".into());
                    }
                    turns.push(Turn::text("assistant", reply.text));
                    turns.push(Turn::text("user", note));
                }
            }
            continue;
        }
        if reply.calls.len() > MAX_CALLS || round == MAX_ROUNDS {
            return Err("工具调用次数过多".into());
        }
        let mut results = Vec::new();
        for call in &reply.calls {
            let done = execute(session, call, &mut transport, &mut status, &mut confirm);
            results.push((call, done));
        }
        turns.push(assistant_call(&reply));
        for (call, done) in results {
            turns.push(tool_turn(call, done));
        }
    }
    Err("工具调用次数过多".into())
}

pub fn definitions(session: &Session) -> Vec<ToolSpec> {
    let mut tools = Vec::new();
    if !session.root.trim().is_empty() {
        tools.push(spec("read_file", "读取文件夹里的一个文件。path 是相对路径。", json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"]})));
        tools.push(spec("write_file", "新建或覆盖文件夹里的文本文件。", json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]})));
    }
    if session.search.is_some() {
        tools.push(spec("web_search", "搜索网页。query 是搜索词。", json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"]})));
        tools.push(spec("web_fetch", "打开一个 http 或 https 地址并读取正文。", json!({"type":"object","properties":{"url":{"type":"string"}},"required":["url"]})));
    }
    if !session.root.trim().is_empty() && matches!(session.terminal.as_str(), "ask" | "allow") {
        tools.push(spec("terminal", "在文件夹里启动一条 PowerShell 命令。", json!({"type":"object","properties":{"command":{"type":"string"}},"required":["command"]})));
    }
    if session.mcp {
        for tool in &session.mcp_tools {
            tools.push(spec(&tool.name, &tool.description, tool.schema.clone()));
        }
    }
    tools
}

fn spec(name: &str, description: &str, parameters: Value) -> ToolSpec {
    ToolSpec { name: name.to_string(), description: description.to_string(), parameters }
}

fn execute<F, S, C>(session: &Session, call: &ToolCall, transport: &mut F, status: &mut S, confirm: &mut C) -> Done
where
    F: FnMut(&HttpRequest) -> Result<HttpResponse, String>,
    S: FnMut(&str),
    C: FnMut(&str) -> Permit,
{
    let args = match serde_json::from_str::<Value>(&call.arguments) {
        Ok(value) if value.is_object() => value,
        Ok(_) => return text_done("参数不是对象"),
        Err(_) => return text_done("参数不是 JSON"),
    };
    let result = match call.name.as_str() {
        "read_file" => {
            status("正在读取文件…");
            read_file(&session.root, field(&args, "path"))
        }
        "write_file" => {
            status("正在写入文件…");
            write_file(&session.root, field(&args, "path"), field(&args, "content"))
        }
        "web_search" => {
            status("正在搜索…");
            let Some(provider) = &session.search else {
                return text_done("没有可用的搜索提供方");
            };
            match crate::search::query(provider, &field(&args, "query"), transport) {
                Ok(text) => text_done(text),
                Err(err) => text_done(err),
            }
        }
        "web_fetch" => {
            status("正在打开网页…");
            match crate::search::fetch(&field(&args, "url"), transport) {
                Ok(text) => text_done(text),
                Err(err) => text_done(err),
            }
        }
        "terminal" => run_terminal(session, &field(&args, "command"), status, confirm),
        name if name.starts_with("mcp_") => {
            status("正在调用工具…");
            text_done(crate::mcp::invoke(name, &args))
        }
        name => text_done(format!("没有这个工具：{name}")),
    };
    result
}

fn read_file(root: &str, path: String) -> Done {
    if path.is_empty() {
        return text_done("无法读取：请填写路径");
    }
    let bytes = match folder::bytes(root, &path) {
        Ok(bytes) => bytes,
        Err(err) => return text_done(format!("无法读取：{err}")),
    };
    if documents::known(&path) {
        return match documents::read_known(&path, &bytes) {
            Ok(Extracted::Text(body)) => text_done(if body.trim().is_empty() { "这个文件没有可提取的文字".into() } else { body }),
            Ok(Extracted::Image { note, part }) => Done { text: note, images: vec![part] },
            Err(err) => text_done(format!("无法读取：{err}")),
        };
    }
    match folder::read(root, &path) {
        Ok(folder::Preview::Text { body, truncated }) => {
            let text = if truncated { format!("{body}\n（只读取前 10 万字）") } else { body };
            text_done(text)
        }
        Ok(folder::Preview::Binary) => text_done(format!("无法读取：{path} 不是文本文件")),
        Err(err) => text_done(format!("无法读取：{err}")),
    }
}

fn write_file(root: &str, path: String, content: String) -> Done {
    if path.is_empty() {
        return text_done("无法写入：请填写路径");
    }
    match folder::write_rel(root, &path, content.as_bytes()) {
        Ok(saved) => text_done(format!("已写入 {saved}")),
        Err(err) => text_done(format!("无法写入：{err}")),
    }
}

fn run_terminal<S, C>(session: &Session, command: &str, status: &mut S, confirm: &mut C) -> Done
where
    S: FnMut(&str),
    C: FnMut(&str) -> Permit,
{
    if session.terminal != "ask" && session.terminal != "allow" {
        return text_done("没有这个工具：terminal");
    }
    if command.trim().is_empty() {
        return text_done("请填写命令");
    }
    if command.chars().count() > 4000 {
        return text_done("命令过长");
    }
    let first = command.lines().next().unwrap_or(command);
    let first: String = first.chars().take(80).collect();
    if session.terminal == "ask" {
        match confirm(command) {
            Permit::Allow => {}
            Permit::Deny => return text_done("用户拒绝了这条命令"),
            Permit::Timeout => return text_done("等待确认超时"),
        }
    }
    status(&format!("正在执行命令… {first}"));
    match crate::terminal::run(&session.root, command) {
        Ok(text) => text_done(text),
        Err(err) => text_done(err),
    }
}

fn assistant_call(reply: &ModelReply) -> Turn {
    let mut turn = Turn::text("assistant", reply.text.clone());
    turn.tool_calls = reply.calls.clone();
    turn
}

fn tool_turn(call: &ToolCall, done: Done) -> Turn {
    Turn {
        role: "tool".into(),
        content: clip(&done.text),
        tool_calls: Vec::new(),
        tool_call_id: call.id.clone(),
        tool_name: call.name.clone(),
        images: done.images,
    }
}

fn text_done(text: impl Into<String>) -> Done {
    Done { text: text.into(), images: Vec::new() }
}

fn field(value: &Value, key: &str) -> String {
    value.get(key).and_then(|item| item.as_str()).unwrap_or("").to_string()
}

fn clip(text: &str) -> String {
    if text.chars().count() <= 100_000 {
        text.to_string()
    } else {
        let body: String = text.chars().take(100_000).collect();
        format!("{body}\n（只保留前 10 万字）")
    }
}

fn last_tool_has_image(turns: &[Turn]) -> bool {
    turns.iter().rev().take_while(|turn| turn.role == "tool").any(|turn| !turn.images.is_empty())
}

fn strip_tool_images(turns: &mut [Turn]) {
    for turn in turns.iter_mut().rev().take_while(|turn| turn.role == "tool") {
        turn.images.clear();
    }
}
