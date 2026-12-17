use serde::{Deserialize, Serialize};

use crate::bots;
use crate::folder;
use crate::http_client::{HttpRequest, HttpResponse};
use crate::media::{self, Outcome};
use crate::providers::{self, Provider, Turn};
use crate::store::{self, Store};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Message {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    #[serde(default, skip_serializing_if = "crate::usage::omit")]
    pub input_tokens: u64,
    #[serde(default, skip_serializing_if = "crate::usage::omit")]
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::documents::Attachment>,
}

pub struct Prepared {
    store: Store,
    dir: String,
    runtime: Provider,
    prompt: String,
    style: String,
    user_text: String,
    turns: Vec<Turn>,
    session: crate::tools::Session,
}

pub fn load(store: &Store, bot_id: &str) -> Result<Vec<Message>, String> {
    store.load_vec(&chat_file(bot_id)?)
}

pub fn prepare(store: &Store, bot_id: &str, content: &str) -> Result<Prepared, String> {
    prepare_with(store, bot_id, content, &[])
}

pub fn prepare_with(store: &Store, bot_id: &str, content: &str, files: &[(String, Vec<u8>)]) -> Result<Prepared, String> {
    let content = content.trim();
    if content.is_empty() && files.is_empty() {
        return Err("请输入消息".into());
    }
    if content.chars().count() > 100_000 {
        return Err("消息太长".into());
    }
    if files.len() > 4 {
        return Err("一次最多添加 4 个文件".into());
    }
    let bot = bots::get(store, bot_id)?;
    if bot.provider_id.is_empty() {
        return Err("请先为这个 Bot 选择模型提供方".into());
    }
    let provider = providers::get(store, &bot.provider_id).map_err(|_| "请重新选择模型提供方".to_string())?;
    let mut runtime = provider;
    if !bot.model.trim().is_empty() {
        runtime.model = bot.model.trim().to_string();
    }
    if runtime.model.trim().is_empty() {
        return Err("请填写模型名".into());
    }
    let dir = crate::documents::bot_dir(bot_id)?;
    let mut attachments = Vec::new();
    for (name, bytes) in files {
        attachments.push(crate::documents::put(store, &dir, name, bytes)?);
    }
    let mut stored = load(store, bot_id)?;
    stored.push(Message {
        role: "user".into(),
        content: content.to_string(),
        file: String::new(),
        input_tokens: 0,
        output_tokens: 0,
        attachments,
    });
    let turns = turns_from(store, bot_id, &stored)?;
    save(store, bot_id, &stored)?;
    let session = session_for(store, &bot, &bot.folder, &bot.terminal)?;
    Ok(Prepared {
        store: store.clone(),
        dir: media::bot_dir(bot_id)?,
        runtime,
        style: bot.prompt.clone(),
        prompt: bot.prompt,
        user_text: content.to_string(),
        turns,
        session,
    })
}

fn turns_from(store: &Store, bot_id: &str, messages: &[Message]) -> Result<Vec<Turn>, String> {
    let last = messages.iter().rposition(|message| message.role == "user");
    let dir = crate::documents::bot_dir(bot_id)?;
    let mut turns = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role != "user" && message.role != "assistant" {
            continue;
        }
        if message.role == "assistant" && message.content.trim().is_empty() {
            continue;
        }
        let latest = Some(index) == last;
        let names = message.attachments.iter().map(|item| item.name.clone()).collect::<Vec<_>>();
        let mut blobs = Vec::new();
        if latest {
            for item in &message.attachments {
                blobs.push((item.name.clone(), crate::documents::load(store, &dir, &item.id)?));
            }
        }
        let files = blobs.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())).collect::<Vec<_>>();
        let (content, images) = crate::documents::present(&message.content, &names, &files, latest);
        if content.trim().is_empty() && images.is_empty() {
            continue;
        }
        let mut turn = Turn::text(message.role.clone(), content);
        turn.images = images;
        turns.push(turn);
    }
    Ok(turns)
}

fn session_for(store: &Store, bot: &crate::bots::Bot, root: &str, terminal: &str) -> Result<crate::tools::Session, String> {
    let search = if bot.search && !bot.search_provider_id.is_empty() {
        providers::get(store, &bot.search_provider_id).ok().filter(|provider| providers::task_of(&provider.task).ok() == Some("search"))
    } else {
        None
    };
    let (mcp_tools, mcp_note) = if bot.mcp {
        let servers = crate::mcp::load(store)?;
        crate::mcp::catalog(&servers)
    } else {
        (Vec::new(), String::new())
    };
    Ok(crate::tools::Session {
        root: root.to_string(),
        search,
        terminal: terminal.to_string(),
        mcp: bot.mcp,
        mcp_tools,
        note: mcp_note,
    })
}

pub fn run<F>(prepared: Prepared, transport: F) -> Result<Outcome, String>
where
    F: FnMut(&HttpRequest) -> Result<HttpResponse, String>,
{
    run_with(prepared, transport, |_| {}, |_| crate::tools::Permit::Allow)
}

pub fn run_with<F, S, C>(prepared: Prepared, transport: F, status: S, confirm: C) -> Result<Outcome, String>
where
    F: FnMut(&HttpRequest) -> Result<HttpResponse, String>,
    S: FnMut(&str),
    C: FnMut(&str) -> crate::tools::Permit,
{
    let task = providers::task_of(&prepared.runtime.task)?;
    if task != "chat" {
        return media::generate(
            &prepared.store,
            &prepared.runtime,
            &prepared.style,
            &prepared.user_text,
            &prepared.dir,
            media::POLL_PAUSE,
            transport,
        );
    }
    let mut system = if prepared.session.root.trim().is_empty() {
        folder::compose(&prepared.prompt, &prepared.session.root)
    } else {
        folder::brief(&prepared.prompt, &prepared.session.root)
    };
    if !prepared.session.note.trim().is_empty() {
        system = format!("{system}\n\n{}", prepared.session.note.trim());
    }
    let (text, spent) = crate::tools::run(
        &prepared.runtime,
        &system,
        prepared.turns,
        &prepared.session,
        transport,
        status,
        confirm,
    )?;
    let mut outcome = Outcome::text(text);
    outcome.input_tokens = spent.input;
    outcome.output_tokens = spent.output;
    Ok(outcome)
}

pub fn commit_reply(store: &Store, bot_id: &str, reply: &str) -> Result<Vec<Message>, String> {
    commit_with(store, bot_id, reply, "", 0, 0)
}

pub fn commit_with(
    store: &Store,
    bot_id: &str,
    reply: &str,
    file: &str,
    input_tokens: u64,
    output_tokens: u64,
) -> Result<Vec<Message>, String> {
    let reply = reply.trim();
    let file = file.trim();
    if reply.is_empty() && file.is_empty() {
        return commit_error(store, bot_id, "模型没有返回文本");
    }
    let text = if reply.is_empty() { "已生成文件".to_string() } else { reply.to_string() };
    push(store, bot_id, "assistant", &text, file, input_tokens, output_tokens)
}

pub fn commit_error(store: &Store, bot_id: &str, text: &str) -> Result<Vec<Message>, String> {
    let text = text.trim();
    let text = if text.is_empty() { "请求失败" } else { text };
    push(store, bot_id, "error", text, "", 0, 0)
}

pub fn delete_chat(store: &Store, bot_id: &str) -> Result<(), String> {
    store.remove(&chat_file(bot_id)?)?;
    if let Ok(dir) = crate::documents::bot_dir(bot_id) {
        store.remove_tree(&dir)?;
    }
    store.remove_tree(&media::bot_dir(bot_id)?)
}

pub fn delete_bot(store: &Store, id: &str) -> Result<(), String> {
    bots::delete(store, id)?;
    let forgotten = crate::group::forget_bot(store, id);
    let removed = store.remove(&chat_file(id)?);
    let attached = crate::documents::bot_dir(id).and_then(|dir| store.remove_tree(&dir));
    let media = store.remove_tree(&media::bot_dir(id)?);
    forgotten.and(removed).and(attached).and(media)
}

pub fn dispatch<F>(store: &Store, bot_id: &str, content: &str, transport: F) -> Result<Vec<Message>, String>
where
    F: FnMut(&HttpRequest) -> Result<HttpResponse, String>,
{
    let prepared = prepare(store, bot_id, content)?;
    match run(prepared, transport) {
        Ok(outcome) => commit_with(store, bot_id, &outcome.text, &outcome.file, outcome.input_tokens, outcome.output_tokens),
        Err(err) => commit_error(store, bot_id, &err),
    }
}

fn push(
    store: &Store,
    bot_id: &str,
    role: &str,
    content: &str,
    file: &str,
    input_tokens: u64,
    output_tokens: u64,
) -> Result<Vec<Message>, String> {
    let _ = bots::get(store, bot_id)?;
    let mut messages = load(store, bot_id)?;
    messages.push(Message {
        role: role.to_string(),
        content: content.to_string(),
        file: file.to_string(),
        input_tokens,
        output_tokens,
        attachments: Vec::new(),
    });
    save(store, bot_id, &messages)?;
    Ok(messages)
}

fn save(store: &Store, bot_id: &str, messages: &[Message]) -> Result<(), String> {
    store.save_vec(&chat_file(bot_id)?, messages)
}

fn chat_file(id: &str) -> Result<String, String> {
    if !store::is_safe_id(id) {
        return Err("非法 Bot 编号".into());
    }
    Ok(format!("chats/{id}.json"))
}
