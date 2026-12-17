use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::store::{self, Store};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const FILE: &str = "mcp.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Server {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub struct Exposed {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

struct ToolInfo {
    public: String,
    remote: String,
    description: String,
    schema: Value,
}

struct Live {
    child: Child,
    stdin: ChildStdin,
    incoming: mpsc::Receiver<Result<Value, String>>,
    tools: Vec<ToolInfo>,
    next_id: i64,
}

static LIVE: Mutex<Option<HashMap<String, Live>>> = Mutex::new(None);

pub fn draft() -> Server {
    Server {
        id: String::new(),
        name: String::new(),
        command: String::new(),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        enabled: true,
    }
}

pub fn load(store: &Store) -> Result<Vec<Server>, String> {
    store.load_vec(FILE)
}

pub fn save(store: &Store, items: &[Server]) -> Result<(), String> {
    store.save_vec(FILE, items)
}

pub fn validate(mut server: Server) -> Result<Server, String> {
    server.name = server.name.trim().to_string();
    if server.name.is_empty() {
        return Err("请填写 MCP 服务名字".into());
    }
    if server.name.chars().count() > 40 {
        return Err("MCP 服务名字过长".into());
    }
    server.command = server.command.trim().to_string();
    if server.command.is_empty() {
        return Err("请填写命令".into());
    }
    if server.args.len() > 20 || server.args.iter().any(|item| item.chars().count() > 500) {
        return Err("参数过多或过长".into());
    }
    if server.env.len() > 40 {
        return Err("环境变量过多".into());
    }
    for (key, value) in &server.env {
        if key.trim().is_empty() || key.chars().count() > 100 || value.chars().count() > 2000 {
            return Err("环境变量无效".into());
        }
    }
    if !server.id.is_empty() && !store::is_safe_id(&server.id) {
        return Err("非法编号".into());
    }
    Ok(server)
}

pub fn upsert(store: &Store, mut server: Server) -> Result<Server, String> {
    server = validate(server)?;
    if server.id.is_empty() {
        server.id = store::new_id();
    }
    let mut all = load(store)?;
    if let Some(pos) = all.iter().position(|item| item.id == server.id) {
        all[pos] = server.clone();
    } else {
        all.push(server.clone());
    }
    save(store, &all)?;
    Ok(server)
}

pub fn delete(store: &Store, id: &str) -> Result<(), String> {
    if !store::is_safe_id(id) {
        return Err("非法编号".into());
    }
    let mut all = load(store)?;
    let before = all.len();
    all.retain(|item| item.id != id);
    if all.len() == before {
        return Err("MCP 服务不存在".into());
    }
    save(store, &all)?;
    shutdown_one(id);
    Ok(())
}

pub fn accept_version(version: &str) -> bool {
    version.starts_with("2024-") || version.starts_with("2025-")
}

pub fn catalog(servers: &[Server]) -> (Vec<Exposed>, String) {
    let mut guard = LIVE.lock().unwrap_or_else(|err| err.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let enabled: HashSet<String> = servers.iter().filter(|item| item.enabled).map(|item| item.id.clone()).collect();
    let stale: Vec<String> = map.keys().filter(|id| !enabled.contains(*id)).cloned().collect();
    for id in stale {
        if let Some(mut live) = map.remove(&id) {
            stop(&mut live);
        }
    }
    let mut used = HashSet::new();
    for live in map.values() {
        for tool in &live.tools {
            used.insert(tool.public.clone());
        }
    }
    let mut notes = Vec::new();
    for server in servers.iter().filter(|item| item.enabled) {
        if map.contains_key(&server.id) {
            continue;
        }
        match connect(server, &mut used) {
            Ok(live) => {
                map.insert(server.id.clone(), live);
            }
            Err(err) => notes.push(format!("{}：{err}", server.name)),
        }
    }
    let mut exposed = Vec::new();
    for server in servers.iter().filter(|item| item.enabled) {
        if let Some(live) = map.get(&server.id) {
            for tool in &live.tools {
                exposed.push(Exposed {
                    name: tool.public.clone(),
                    description: tool.description.clone(),
                    schema: tool.schema.clone(),
                });
            }
        }
    }
    (exposed, notes.join("\n"))
}

pub fn invoke(name: &str, arguments: &Value) -> String {
    let mut guard = LIVE.lock().unwrap_or_else(|err| err.into_inner());
    let Some(map) = guard.as_mut() else {
        return "MCP 服务已退出".into();
    };
    let Some(id) = map
        .iter()
        .find(|(_, live)| live.tools.iter().any(|tool| tool.public == name))
        .map(|(id, _)| id.clone())
    else {
        return format!("没有这个工具：{name}");
    };
    let remote = map.get(&id).and_then(|live| live.tools.iter().find(|tool| tool.public == name).map(|tool| tool.remote.clone()));
    let Some(remote) = remote else {
        return format!("没有这个工具：{name}");
    };
    let Some(live) = map.get_mut(&id) else {
        return "MCP 服务已退出".into();
    };
    match rpc(live, "tools/call", json!({"name": remote, "arguments": arguments}), Duration::from_secs(60)) {
        Ok(value) => tool_text(&value),
        Err(err) => {
            if err.contains("已退出") || err.contains("超时") {
                if let Some(mut live) = map.remove(&id) {
                    stop(&mut live);
                }
            }
            err
        }
    }
}

pub fn shutdown() {
    let mut guard = LIVE.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(map) = guard.as_mut() {
        for (_, mut live) in map.drain() {
            stop(&mut live);
        }
    }
}

fn shutdown_one(id: &str) {
    let mut guard = LIVE.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(map) = guard.as_mut() {
        if let Some(mut live) = map.remove(id) {
            stop(&mut live);
        }
    }
}

fn connect(server: &Server, used: &mut HashSet<String>) -> Result<Live, String> {
    let mut command = Command::new(&server.command);
    command.args(&server.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    for (key, value) in &server.env {
        command.env(key, value);
    }
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let mut child = command.spawn().map_err(|err| format!("MCP 服务无法启动：{err}"))?;
    let stdin = child.stdin.take().ok_or_else(|| "MCP 服务无法启动".to_string())?;
    let stdout = child.stdout.take().ok_or_else(|| "MCP 服务无法启动".to_string())?;
    let (tx, incoming) = mpsc::channel();
    thread::spawn(move || read_loop(stdout, tx));
    let mut live = Live { child, stdin, incoming, tools: Vec::new(), next_id: 1 };
    if let Err(err) = handshake(&mut live, server, used) {
        stop(&mut live);
        return Err(err);
    }
    Ok(live)
}

fn handshake(live: &mut Live, server: &Server, used: &mut HashSet<String>) -> Result<(), String> {
    let ready = rpc(
        live,
        "initialize",
        json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "LocalBot", "version": "0.1.0"}
        }),
        Duration::from_secs(60),
    )?;
    let version = ready.pointer("/result/protocolVersion").and_then(|item| item.as_str()).unwrap_or("");
    if !accept_version(version) {
        return Err("MCP 协议版本不兼容".into());
    }
    write_frame(&mut live.stdin, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
    let mut cursor = String::new();
    loop {
        let mut params = json!({});
        if !cursor.is_empty() {
            params["cursor"] = json!(cursor);
        }
        let listed = rpc(live, "tools/list", params, Duration::from_secs(60))?;
        let tools = listed.pointer("/result/tools").and_then(|item| item.as_array()).cloned().unwrap_or_default();
        for tool in tools {
            if live.tools.len() >= 100 {
                return Ok(());
            }
            let remote = tool.get("name").and_then(|item| item.as_str()).unwrap_or("").trim().to_string();
            if remote.is_empty() {
                continue;
            }
            let public = public_name(&server.name, &remote, used);
            let schema = tool.get("inputSchema").cloned().filter(|item| item.is_object()).unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            live.tools.push(ToolInfo {
                public,
                remote,
                description: tool.get("description").and_then(|item| item.as_str()).unwrap_or("").to_string(),
                schema,
            });
        }
        cursor = listed.pointer("/result/nextCursor").and_then(|item| item.as_str()).unwrap_or("").to_string();
        if cursor.is_empty() {
            break;
        }
    }
    Ok(())
}

fn rpc(live: &mut Live, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
    let id = live.next_id;
    live.next_id += 1;
    write_frame(&mut live.stdin, &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err("MCP 调用超时".into());
        }
        match live.incoming.recv_timeout(left) {
            Ok(Ok(value)) if value.get("id").and_then(|item| item.as_i64()) == Some(id) => {
                if let Some(message) = value.pointer("/error/message").and_then(|item| item.as_str()) {
                    return Err(message.to_string());
                }
                return Ok(value);
            }
            Ok(Ok(_)) => continue,
            Ok(Err(err)) => return Err(err),
            Err(mpsc::RecvTimeoutError::Timeout) => return Err("MCP 调用超时".into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("MCP 服务已退出".into()),
        }
    }
}

fn tool_text(value: &Value) -> String {
    let parts = value.pointer("/result/content").and_then(|item| item.as_array());
    let text = parts
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("text").and_then(|text| text.as_str()))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    if text.trim().is_empty() {
        "MCP 没有返回文本".into()
    } else {
        text
    }
}

fn public_name(server: &str, tool: &str, used: &mut HashSet<String>) -> String {
    let raw = format!("mcp_{}_{}", slug(server), slug(tool));
    let mut base: String = raw.chars().filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_').take(64).collect();
    if base.trim_matches('_').is_empty() {
        base = "mcp_tool".into();
    }
    let mut name = base.clone();
    let mut number = 2;
    while used.contains(&name) {
        let suffix = format!("_{number}");
        let keep = 64usize.saturating_sub(suffix.len());
        name = format!("{}{suffix}", base.chars().take(keep).collect::<String>());
        number += 1;
    }
    used.insert(name.clone());
    name
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

fn read_loop(mut stdout: impl Read + Send + 'static, tx: mpsc::Sender<Result<Value, String>>) {
    loop {
        match read_frame(&mut stdout) {
            Ok(value) => {
                if tx.send(Ok(value)).is_err() {
                    break;
                }
            }
            Err(err) => {
                let _ = tx.send(Err(err));
                break;
            }
        }
    }
}

fn read_frame(reader: &mut impl Read) -> Result<Value, String> {
    let mut header = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if reader.read(&mut byte).map_err(|_| "MCP 服务已退出".to_string())? == 0 {
            return Err("MCP 服务已退出".into());
        }
        header.push(byte[0]);
        if header.ends_with(b"\r\n\r\n") {
            break;
        }
        if header.len() > 8192 {
            return Err("MCP 头部过长".into());
        }
    }
    let text = String::from_utf8_lossy(&header);
    let mut length = None;
    for line in text.split("\r\n") {
        if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = rest.trim().parse().ok();
        }
    }
    let length = length.ok_or("MCP 帧缺少长度")?;
    if length > 8 * 1024 * 1024 {
        return Err("MCP 响应过大".into());
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).map_err(|_| "MCP 服务已退出".to_string())?;
    serde_json::from_slice(&body).map_err(|_| "MCP 返回的不是 JSON".to_string())
}

fn write_frame(writer: &mut impl Write, value: &Value) -> Result<(), String> {
    let body = serde_json::to_vec(value).map_err(|_| "MCP 请求无法编码".to_string())?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len()).map_err(|_| "MCP 服务已退出".to_string())?;
    writer.write_all(&body).map_err(|_| "MCP 服务已退出".to_string())?;
    writer.flush().map_err(|_| "MCP 服务已退出".to_string())
}

fn stop(live: &mut Live) {
    let id = live.child.id().to_string();
    let _ = Command::new("taskkill").args(["/F", "/T", "/PID", &id]).output();
    let _ = live.child.kill();
    let _ = live.child.wait();
}

pub fn fixture_stdio() {
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let stdout = std::io::stdout();
    let mut writer = stdout.lock();
    while let Ok(message) = read_frame(&mut reader) {
        if let Some(reply) = fixture_reply(&message) {
            if write_frame(&mut writer, &reply).is_err() {
                break;
            }
        }
    }
}

fn fixture_reply(message: &Value) -> Option<Value> {
    let method = message.get("method").and_then(|item| item.as_str()).unwrap_or("");
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    match method {
        "initialize" => {
            let version = message.pointer("/params/protocolVersion").and_then(|item| item.as_str()).unwrap_or("");
            let protocol = if accept_version(version) { "2025-03-26" } else { "1999-01-01" };
            Some(json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": protocol, "capabilities": {}, "serverInfo": {"name": "fixture", "version": "0"}}}))
        }
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"tools": [{"name": "echo", "description": "回声", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}
        })),
        "tools/call" => {
            let text = message.pointer("/params/arguments/text").and_then(|item| item.as_str()).unwrap_or("");
            Some(json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": text}]}}))
        }
        _ => None,
    }
}
