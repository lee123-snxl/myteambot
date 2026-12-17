mod explorer;
mod shell;

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use crate::bots::{self, Bot};
use crate::chat::{self, Message};
use crate::folder::{self, Entry};
use crate::group::{self, Group, GroupFile, GroupMessage};
use crate::http_client;
use crate::mcp::{self, Server};
use crate::media::{self, Outcome};
use crate::mention;
use crate::providers::{self, Provider, TestReport};
use crate::store::Store;
use crate::tools::Permit;
use crate::trigger::{self, Action};
use crate::usage;
use shell::{
    bar_action, danger_button, group_title, note, page, primary_button, sticky_body, sticky_header, tab_label, tab_strip,
    Activity, Tab, TabEvent, ACCENT, BORDER, BRIGHT, CARD, DANGER, EDITOR_BG, ERROR_BG, INPUT_BG, INPUT_BORDER, MUTED,
    TEXT, USER_BUBBLE, WARN,
};

pub fn launch() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 780.0])
            .with_min_inner_size([900.0, 620.0])
            .with_title("本机 Bot"),
        ..Default::default()
    };
    eframe::run_native(
        "本机 Bot",
        options,
        Box::new(|cc| {
            shell::install_style(&cc.egui_ctx);
            let font_error = install_cjk(&cc.egui_ctx).err();
            let mut app = App::new();
            if let Some(err) = font_error {
                app.set_err(format!("中文字体加载失败：{err}"));
            }
            Ok(Box::new(app))
        }),
    )
}

fn install_cjk(ctx: &egui::Context) -> Result<(), String> {
    let bytes = crate::font::load_system_cjk()?;
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "cjk".to_owned(),
        std::sync::Arc::new(egui::FontData::from_owned(bytes)),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "cjk".to_owned());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .insert(0, "cjk".to_owned());
    ctx.set_fonts(fonts);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Home,
    Provider,
    Bot,
    Chat,
    Group,
    Mcp,
    Trigger,
}

/// 编辑区的标签：主页面（对话或表单）、群组设置、文件夹预览、群组文件预览。
#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Main,
    Settings,
    Browse,
    Attach,
}

enum Nav {
    NewProvider,
    NewSearch,
    NewBot,
    NewGroup,
    NewMcp,
    NewTrigger,
    Provider(String),
    Bot(String),
    Chat(String),
    Group(String),
    Mcp(String),
    Trigger(String),
}

#[derive(Clone)]
enum Confirm {
    Provider(String),
    Bot(String),
    Group(String),
    Chat(String),
    Mcp(String),
    Trigger(String),
}

enum Note {
    Status(String),
    Ask { command: String, reply: Sender<bool> },
    Done(Result<Outcome, String>),
}

enum Drain {
    Keep(Receiver<Note>),
    Done(Result<Outcome, String>),
}

#[derive(Clone, Copy)]
enum ProbeKind {
    Test,
    Models,
}

enum Job {
    Chat { bot_id: String, rx: Receiver<Note> },
    Group {
        group_id: String,
        bot_id: String,
        rest: Vec<String>,
        rx: Receiver<Note>,
    },
    Probe {
        kind: ProbeKind,
        provider_id: Option<String>,
        rx: Receiver<Result<TestReport, String>>,
    },
}

struct App {
    store: Store,
    providers: Vec<Provider>,
    bots: Vec<Bot>,
    panel: Panel,
    view: View,
    activity: Activity,
    side_open: bool,
    provider_form: Provider,
    provider_base: Provider,
    bot_form: Bot,
    bot_base: Bot,
    chat_id: String,
    messages: Vec<Message>,
    groups: Vec<Group>,
    group_id: String,
    group_name: String,
    group_name_base: String,
    group_folder: String,
    group_folder_base: String,
    group_terminal: String,
    group_terminal_base: String,
    group_messages: Vec<GroupMessage>,
    group_files: Vec<GroupFile>,
    browse_dir: String,
    browse_entries: Vec<Entry>,
    browse_truncated: bool,
    browse_file: String,
    browse_text: String,
    browse_name: String,
    browse_body: String,
    browse_error: String,
    join_search: String,
    preview_id: String,
    preview_text: String,
    input: String,
    pending_files: Vec<(String, Vec<u8>)>,
    work_status: String,
    permit_command: String,
    permit_tx: Option<Sender<bool>>,
    mcp_servers: Vec<Server>,
    mcp_form: Server,
    mcp_base: Server,
    mcp_args: String,
    mcp_args_base: String,
    mcp_env: String,
    mcp_env_base: String,
    triggers: Vec<trigger::Trigger>,
    trigger_form: trigger::Trigger,
    trigger_base: trigger::Trigger,
    notice: String,
    notice_ok: bool,
    notice_at: Instant,
    models: Vec<String>,
    textures: HashMap<String, egui::TextureHandle>,
    job: Option<Job>,
    confirm: Option<Confirm>,
    focus_input: bool,
    mention_cursor: usize,
    mention_focused: bool,
    data_dir: String,
}

impl Drop for App {
    fn drop(&mut self) {
        mcp::shutdown();
    }
}

impl App {
    fn new() -> Self {
        let data_dir = crate::store::default_data_dir();
        let (store, mut notice) = match Store::open(&data_dir) {
            Ok(store) => (store, String::new()),
            Err(err) => {
                let fallback = std::env::temp_dir().join("LocalBot");
                let store = Store::open(&fallback).expect("无法创建数据目录");
                (store, err)
            }
        };
        let providers = match providers::list(&store) {
            Ok(items) => items,
            Err(err) => {
                notice = err;
                Vec::new()
            }
        };
        let bots = match bots::list(&store) {
            Ok(items) => items,
            Err(err) => {
                if notice.is_empty() {
                    notice = err;
                }
                Vec::new()
            }
        };
        let groups = match group::list(&store) {
            Ok(items) => items,
            Err(err) => {
                if notice.is_empty() {
                    notice = err;
                }
                Vec::new()
            }
        };
        let mcp_servers = match mcp::load(&store) {
            Ok(items) => items,
            Err(err) => {
                if notice.is_empty() {
                    notice = err;
                }
                Vec::new()
            }
        };
        let triggers = match trigger::list(&store) {
            Ok(items) => items,
            Err(err) => {
                if notice.is_empty() {
                    notice = err;
                }
                Vec::new()
            }
        };
        let provider_form = Provider::draft("openai");
        let bot_form = Bot::draft();
        let mcp_form = mcp::draft();
        let trigger_form = trigger::draft();
        Self {
            data_dir: store.root().display().to_string(),
            store,
            providers,
            bots,
            panel: Panel::Home,
            view: View::Main,
            activity: Activity::Talk,
            side_open: true,
            provider_base: provider_form.clone(),
            provider_form,
            bot_base: bot_form.clone(),
            bot_form,
            chat_id: String::new(),
            messages: Vec::new(),
            groups,
            group_id: String::new(),
            group_name: String::new(),
            group_name_base: String::new(),
            group_folder: String::new(),
            group_folder_base: String::new(),
            group_terminal: String::new(),
            group_terminal_base: String::new(),
            group_messages: Vec::new(),
            group_files: Vec::new(),
            browse_dir: String::new(),
            browse_entries: Vec::new(),
            browse_truncated: false,
            browse_file: String::new(),
            browse_text: String::new(),
            browse_name: String::new(),
            browse_body: String::new(),
            browse_error: String::new(),
            join_search: String::new(),
            preview_id: String::new(),
            preview_text: String::new(),
            input: String::new(),
            pending_files: Vec::new(),
            work_status: String::new(),
            permit_command: String::new(),
            permit_tx: None,
            mcp_servers,
            mcp_base: mcp_form.clone(),
            mcp_form,
            mcp_args: String::new(),
            mcp_args_base: String::new(),
            mcp_env: String::new(),
            mcp_env_base: String::new(),
            triggers,
            trigger_base: trigger_form.clone(),
            trigger_form,
            notice,
            notice_ok: false,
            notice_at: Instant::now(),
            models: Vec::new(),
            textures: HashMap::new(),
            job: None,
            confirm: None,
            focus_input: false,
            mention_cursor: 0,
            mention_focused: false,
        }
    }

    fn update_frame(&mut self, ctx: &egui::Context) {
        self.poll(ctx);
        self.fix_view();
        self.status_bar(ctx);
        self.activity_bar(ctx);
        if self.side_open {
            self.side_bar(ctx);
        }
        let talking = self.view == View::Main
            && ((self.panel == Panel::Chat && !self.chat_id.is_empty()) || self.in_group());
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(EDITOR_BG)).show(ctx, |ui| {
            self.editor(ui, talking);
        });
        self.notification(ctx, talking);
        self.permit_dialog(ctx);
        self.confirm_dialog(ctx);
        self.tick_triggers(ctx);
    }

    fn fix_view(&mut self) {
        let valid = match self.view {
            View::Main => true,
            View::Settings => self.in_group(),
            View::Browse => matches!(self.panel, Panel::Chat | Panel::Group) && !self.browse_file.is_empty(),
            View::Attach => self.in_group() && !self.preview_id.is_empty(),
        };
        if !valid {
            self.view = View::Main;
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = self.job.take() else {
            return;
        };
        match job {
            Job::Chat { bot_id, rx } => match self.drain(ctx, rx) {
                Drain::Keep(rx) => self.job = Some(Job::Chat { bot_id, rx }),
                Drain::Done(result) => self.finish_chat(bot_id, result),
            },
            Job::Group { group_id, bot_id, rest, rx } => match self.drain(ctx, rx) {
                Drain::Keep(rx) => self.job = Some(Job::Group { group_id, bot_id, rest, rx }),
                Drain::Done(result) => self.finish_group(group_id, bot_id, rest, result),
            },
            Job::Probe { kind, provider_id, rx } => match rx.try_recv() {
                Ok(result) => self.finish_probe(provider_id, result),
                Err(TryRecvError::Empty) => {
                    self.job = Some(Job::Probe { kind, provider_id, rx });
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
                Err(TryRecvError::Disconnected) => self.set_err("请求中断"),
            },
        }
    }

    fn drain(&mut self, ctx: &egui::Context, rx: Receiver<Note>) -> Drain {
        loop {
            match rx.try_recv() {
                Ok(Note::Status(text)) => self.work_status = text,
                Ok(Note::Ask { command, reply }) => {
                    self.permit_command = command;
                    self.permit_tx = Some(reply);
                    ctx.request_repaint_after(Duration::from_millis(80));
                    return Drain::Keep(rx);
                }
                Ok(Note::Done(result)) => {
                    self.work_status.clear();
                    self.permit_command.clear();
                    self.permit_tx = None;
                    return Drain::Done(result);
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(80));
                    return Drain::Keep(rx);
                }
                Err(TryRecvError::Disconnected) => {
                    self.work_status.clear();
                    return Drain::Done(Err("请求中断".into()));
                }
            }
        }
    }

    fn finish_chat(&mut self, bot_id: String, result: Result<Outcome, String>) {
        let saved = match &result {
            Ok(outcome) => chat::commit_with(
                &self.store,
                &bot_id,
                &outcome.text,
                &outcome.file,
                outcome.input_tokens,
                outcome.output_tokens,
            ),
            Err(err) => chat::commit_error(&self.store, &bot_id, err),
        };
        match saved {
            Ok(messages) => {
                if self.panel == Panel::Chat && self.chat_id == bot_id {
                    self.messages = messages;
                    if let Some(root) = self.chat_folder() {
                        self.reload_browse(&root);
                    }
                }
                match result {
                    Ok(_) => self.clear_notice(),
                    Err(err) => self.set_err(err),
                }
            }
            Err(err) => self.set_err(err),
        }
    }

    fn finish_group(&mut self, group_id: String, bot_id: String, rest: Vec<String>, result: Result<Outcome, String>) {
        let saved = match &result {
            Ok(outcome) => group::commit_with(
                &self.store,
                &group_id,
                &bot_id,
                &outcome.text,
                &outcome.file,
                outcome.input_tokens,
                outcome.output_tokens,
            ),
            Err(err) => group::commit_error(&self.store, &group_id, &bot_id, err),
        };
        if let Err(err) = saved {
            self.set_err(err);
            return;
        }
        self.reload_group_messages(&group_id);
        let folder = self.group_folder_base.clone();
        if self.panel == Panel::Group && self.group_id == group_id && !folder.is_empty() {
            self.reload_browse(&folder);
        }
        match &result {
            Ok(_) => self.clear_notice(),
            Err(err) => self.set_err(err.clone()),
        }
        let mut next = Vec::new();
        if let Ok(outcome) = &result {
            if let Ok(targets) = group::followup_ids(&self.store, &group_id, &bot_id, &outcome.text) {
                next.extend(targets);
            }
        }
        for queued in rest {
            if !next.contains(&queued) {
                next.push(queued);
            }
        }
        self.continue_group(group_id, next);
    }

    fn continue_group(&mut self, group_id: String, queue: Vec<String>) {
        match group::take_next(&self.store, &group_id, queue) {
            Ok(Some((prepared, rest))) => {
                self.reload_group_messages(&group_id);
                let bot_id = prepared.bot_id.clone();
                let rx = spawn_work(move |status, confirm| group::run_with(prepared, http_client::send, status, confirm));
                self.work_status.clear();
                self.job = Some(Job::Group { group_id, bot_id, rest, rx });
            }
            Ok(None) => self.reload_group_messages(&group_id),
            Err(err) => self.set_err(err),
        }
    }

    fn send_group(&mut self) {
        if self.job.is_some() {
            return;
        }
        let text = self.input.trim().to_string();
        if (text.is_empty() && self.pending_files.is_empty()) || self.group_id.is_empty() {
            return;
        }
        let group_id = self.group_id.clone();
        let files = std::mem::take(&mut self.pending_files);
        let queue = match group::post_with(&self.store, &group_id, &text, &files) {
            Ok(queue) => queue,
            Err(err) => {
                self.pending_files = files;
                self.set_err(err);
                return;
            }
        };
        self.input.clear();
        self.reload_group_messages(&group_id);
        self.clear_notice();
        self.continue_group(group_id, queue);
    }

    fn reload_group_messages(&mut self, group_id: &str) {
        if self.panel == Panel::Group && self.group_id == group_id {
            if let Ok(messages) = group::load(&self.store, group_id) {
                self.group_messages = messages;
            }
        }
    }

    fn finish_probe(&mut self, provider_id: Option<String>, result: Result<TestReport, String>) {
        match result {
            Ok(report) => {
                let detail = report.detail;
                if report.models.is_empty() {
                    self.set_ok(detail);
                    return;
                }
                match self.remember_models(provider_id, report.models) {
                    Ok(()) => self.set_ok(detail),
                    Err(err) => self.set_err(err),
                }
            }
            Err(err) => self.set_err(err),
        }
    }

    fn remember_models(&mut self, provider_id: Option<String>, models: Vec<String>) -> Result<(), String> {
        let models = providers::normalize_models(models);
        self.models = models.clone();
        let Some(id) = provider_id.filter(|id| !id.is_empty()) else {
            self.provider_form.models = models;
            return Ok(());
        };
        let saved = providers::save_models(&self.store, &id, models)?;
        if let Some(slot) = self.providers.iter_mut().find(|item| item.id == saved.id) {
            *slot = saved.clone();
        }
        if self.provider_form.id == saved.id {
            self.provider_form.models = saved.models.clone();
            self.provider_base.models = saved.models;
        }
        Ok(())
    }

    fn editor(&mut self, ui: &mut egui::Ui, talking: bool) {
        let tabs = self.tabs();
        let mut chat_setup = false;
        let mut chat_remove = false;
        let in_chat = self.panel == Panel::Chat && !self.chat_id.is_empty() && self.view == View::Main;
        let event = tab_strip(ui, &tabs, self.view, |ui| {
            if in_chat {
                chat_remove = bar_action(ui, "删除对话");
                chat_setup = bar_action(ui, "配置 Bot");
            }
        });
        match event {
            Some(TabEvent::Select(view)) => self.view = view,
            Some(TabEvent::Close(View::Browse)) => {
                self.browse_file.clear();
                self.browse_text.clear();
            }
            Some(TabEvent::Close(View::Attach)) => {
                self.preview_id.clear();
                self.preview_text.clear();
            }
            Some(TabEvent::Close(_)) | None => {}
        }
        if chat_setup {
            self.navigate(Nav::Bot(self.chat_id.clone()));
            return;
        }
        if chat_remove {
            if self.chat_job(&self.chat_id) {
                self.set_err("这个对话还在回复");
            } else {
                self.confirm = Some(Confirm::Chat(self.chat_id.clone()));
            }
        }
        self.fix_view();
        if talking && self.view == View::Main {
            self.composer(ui);
        }
        match (self.panel, self.view) {
            (Panel::Home, _) => self.show_home(ui),
            (Panel::Provider, _) => self.show_provider(ui),
            (Panel::Bot, _) => self.show_bot(ui),
            (Panel::Mcp, _) => self.show_mcp(ui),
            (Panel::Trigger, _) => self.show_trigger(ui),
            (Panel::Chat | Panel::Group, View::Browse) => {
                let title = self.browse_file.clone();
                let body = self.browse_text.clone();
                show_preview(ui, &title, &body);
            }
            (Panel::Group, View::Attach) => {
                let title = self.group_files.iter().find(|file| file.id == self.preview_id).map(|file| file.name.clone()).unwrap_or_default();
                let body = self.preview_text.clone();
                show_preview(ui, &title, &body);
            }
            (Panel::Group, View::Settings) => self.show_group_settings(ui),
            (Panel::Chat, _) => self.show_chat(ui),
            (Panel::Group, _) => self.show_group(ui),
        }
    }

    fn tabs(&self) -> Vec<Tab> {
        let main = |label: String, dirty: bool| Tab { label, view: View::Main, dirty, closable: false };
        let mut tabs = match self.panel {
            Panel::Home => vec![main("欢迎".into(), false)],
            Panel::Provider => vec![main(
                if self.provider_form.id.is_empty() {
                    if is_search_provider(&self.provider_form) { "新的搜索提供方".into() } else { "新的提供方".into() }
                } else {
                    tab_label(&self.provider_base.name, "提供方")
                },
                self.dirty(),
            )],
            Panel::Bot => vec![main(
                if self.bot_form.id.is_empty() { "新的 Bot".into() } else { tab_label(&self.bot_base.name, "Bot") },
                self.dirty(),
            )],
            Panel::Chat => vec![main(self.bot_label(&self.chat_id), false)],
            Panel::Mcp => vec![main(
                if self.mcp_form.id.is_empty() { "新的 MCP 服务".into() } else { tab_label(&self.mcp_base.name, "MCP") },
                self.dirty(),
            )],
            Panel::Trigger => vec![main(
                if self.trigger_form.id.is_empty() {
                    "新的触发器".into()
                } else {
                    tab_label(&self.trigger_base.name, "触发器")
                },
                self.dirty(),
            )],
            Panel::Group => vec![
                main(tab_label(&self.group_name_base, "群组"), false),
                Tab { label: "设置".into(), view: View::Settings, dirty: self.dirty(), closable: false },
            ],
        };
        if matches!(self.panel, Panel::Chat | Panel::Group) && !self.browse_file.is_empty() {
            let name = self.browse_file.rsplit('/').next().unwrap_or(&self.browse_file).to_string();
            tabs.push(Tab { label: name, view: View::Browse, dirty: false, closable: true });
        }
        if self.in_group() && !self.preview_id.is_empty() {
            if let Some(file) = self.group_files.iter().find(|file| file.id == self.preview_id) {
                tabs.push(Tab { label: file.name.clone(), view: View::Attach, dirty: false, closable: true });
            }
        }
        tabs
    }

    fn show_home(&mut self, ui: &mut egui::Ui) {
        let mut nav = None;
        page(ui, "home", |ui| {
            ui.add_space(24.0);
            ui.label(egui::RichText::new("本机 Bot").size(32.0).color(BRIGHT));
            ui.label(egui::RichText::new("即开即用，只保存在这台电脑上").size(16.0).color(MUTED));
            ui.add_space(28.0);
            ui.label(egui::RichText::new("启动").size(17.5).color(BRIGHT));
            ui.add_space(4.0);
            for (text, target) in [
                ("添加模型提供方…", Nav::NewProvider),
                ("添加搜索提供方…", Nav::NewSearch),
                ("新建 Bot…", Nav::NewBot),
                ("新建群组…", Nav::NewGroup),
                ("新建触发器…", Nav::NewTrigger),
            ] {
                if ui.link(egui::RichText::new(text).size(15.5)).clicked() {
                    nav = Some(target);
                }
            }
            ui.add_space(24.0);
            ui.label(egui::RichText::new("步骤").size(17.5).color(BRIGHT));
            ui.add_space(4.0);
            for line in [
                "1. 在左侧「模型提供方」里添加对话、生图、语音或视频。搜索单独在「搜索提供方」里添加 Brave、Tavily 或 SearXNG。",
                "2. 在左侧「Bot」里新建 Bot，写下名字和提示词。",
                "3. 在左侧「会话」的「单聊」里选择一个 Bot，开始对话。",
                "4. 在「会话」的「群组」里新建群组，到「设置」标签加入 Bot，然后在群里说话。文件在左侧「资源管理器」里放入和浏览。",
                "5. 在左侧「触发器」里设定本地时间或倒计时，到点后向一个 Bot 或一个群组说话。",
            ] {
                ui.add(egui::Label::new(egui::RichText::new(line).color(TEXT)).wrap());
            }
        });
        if let Some(nav) = nav {
            self.navigate(nav);
        }
    }

    fn show_provider(&mut self, ui: &mut egui::Ui) {
        sticky_header(ui, |ui| {
            let search_form = is_search_provider(&self.provider_form);
            ui.heading(match (self.provider_form.id.is_empty(), search_form) {
                (true, true) => "添加搜索提供方",
                (true, false) => "添加模型提供方",
                (false, true) => "编辑搜索提供方",
                (false, false) => "编辑模型提供方",
            });
            self.form_buttons(ui, true);
        });
        sticky_body(ui, "provider-form", |ui| self.provider_form_body(ui));
    }

    fn provider_form_body(&mut self, ui: &mut egui::Ui) {
        let search_form = is_search_provider(&self.provider_form);
        group_title(ui, "常规");
        field(
            ui,
            "名称",
            &mut self.provider_form.name,
            false,
            if search_form { "例如：我的 Brave" } else { "例如：我的 DeepSeek" },
        );
        let previous = self.provider_form.kind.clone();
        let mut kind = previous.clone();
        setting_label(ui, "接口类型");
        egui::ComboBox::from_id_salt("provider-kind")
            .selected_text(providers::kind_label(&kind))
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for item in providers::KINDS {
                    ui.selectable_value(&mut kind, (*item).to_string(), providers::kind_label(item));
                }
            });
        if kind != previous {
            providers::change_kind(&mut self.provider_form, &kind);
            self.models = self.provider_form.models.clone();
        }
        let mut picked_task = if self.provider_form.task.is_empty() {
            "chat".to_string()
        } else {
            self.provider_form.task.clone()
        };
        let task_before = picked_task.clone();
        setting_label(ui, "用途");
        egui::ComboBox::from_id_salt("provider-task")
            .selected_text(providers::task_label(&picked_task))
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for item in providers::TASKS {
                    ui.selectable_value(&mut picked_task, (*item).to_string(), providers::task_label(item));
                }
            });
        if picked_task != task_before {
            self.provider_form.task = if picked_task == "chat" { String::new() } else { picked_task };
        }
        if !providers::supports_task(&self.provider_form.kind, if self.provider_form.task.is_empty() { "chat" } else { &self.provider_form.task }) {
            let only = if crate::search::is_kind(&self.provider_form.kind) {
                "这个接口只能搜索"
            } else {
                "这个接口只能对话"
            };
            ui.label(egui::RichText::new(only).size(13.0).color(WARN));
        }
        self.preset_buttons(ui);
        group_title(ui, "连接");
        field(ui, "接口地址", &mut self.provider_form.base_url, false, "https://");
        if self.provider_form.base_url.contains("example.openai.azure.com") {
            ui.label(egui::RichText::new("把地址改成你的资源，例如 https://my-name.openai.azure.com").size(13.0).color(MUTED));
        }
        field(ui, "API 密钥", &mut self.provider_form.api_key, true, "本地服务通常不用填");
        let search_kind = crate::search::is_kind(&self.provider_form.kind);
        if !search_kind {
        group_title(ui, "模型");
        let model_label = if self.provider_form.kind == "azure" { "部署名" } else { "默认模型" };
        setting_label(ui, model_label);
        let busy = self.job.is_some();
        let mut fetch_models = false;
        ui.horizontal(|ui| {
            let btn_width = 96.0;
            let input_width = (ui.available_width() - btn_width - ui.spacing().item_spacing.x).max(160.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.provider_form.model)
                    .desired_width(input_width)
                    .margin(egui::Margin::symmetric(8, 6))
                    .hint_text("可稍后从模型列表选择"),
            );
            if ui.add_enabled(!busy, egui::Button::new("读取模型").min_size(egui::vec2(btn_width, 30.0))).clicked() {
                fetch_models = true;
            }
        });
        if fetch_models {
            self.start_probe(ProbeKind::Models, true);
        }
        let task = providers::task_of(&self.provider_form.task).unwrap_or("chat");
        let model_hint = match task {
            "image" => "默认模型填生图模型的名字",
            "speech" => "默认模型填语音模型的名字",
            "video" => "默认模型填视频模型的名字",
            _ => "",
        };
        if !model_hint.is_empty() {
            ui.label(egui::RichText::new(model_hint).size(13.0).color(MUTED));
        }
        if task == "speech" {
            field(ui, "语音角色", &mut self.provider_form.voice, false, "留空时 Gemini 用 Kore，其他用 alloy");
        }
        if self.provider_form.kind == "azure" {
            field(ui, "API 版本", &mut self.provider_form.api_version, false, "2024-10-21");
        }
        self.model_chips(ui);
        }
    }

    fn show_bot(&mut self, ui: &mut egui::Ui) {
        let mut go_chat = None;
        sticky_header(ui, |ui| {
            ui.heading(if self.bot_form.id.is_empty() { "新建 Bot" } else { "Bot" });
            self.form_buttons(ui, false);
            if self.bot_form.id.is_empty() {
                note(ui, "保存后，到左侧「会话」的「单聊」里选择这个 Bot。");
            } else if ui.link("和这个 Bot 聊天").clicked() {
                go_chat = Some(self.bot_form.id.clone());
            }
        });
        if let Some(chat_id) = go_chat {
            self.navigate(Nav::Chat(chat_id));
            return;
        }
        sticky_body(ui, "bot-form", |ui| self.bot_form_body(ui));
    }

    fn bot_form_body(&mut self, ui: &mut egui::Ui) {
        group_title(ui, "常规");
        field(ui, "名字", &mut self.bot_form.name, false, "例如：日程助手");
        let options = self
            .providers
            .iter()
            .map(|item| (item.id.clone(), item.name.clone(), item.model.clone()))
            .collect::<Vec<_>>();
        let current = options
            .iter()
            .find(|item| item.0 == self.bot_form.provider_id)
            .map(|item| item.1.clone())
            .unwrap_or_else(|| {
                if self.bot_form.provider_id.is_empty() {
                    "未选择".to_string()
                } else {
                    "提供方已删除".to_string()
                }
            });
        group_title(ui, "模型");
        setting_label(ui, "模型提供方");
        let mut selected = self.bot_form.provider_id.clone();
        egui::ComboBox::from_id_salt("bot-provider")
            .selected_text(current)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut selected, String::new(), "未选择");
                for (id, name, _) in &options {
                    ui.selectable_value(&mut selected, id.clone(), name);
                }
            });
        self.bot_form.provider_id = selected;
        let usage = self.providers.iter().find(|item| item.id == self.bot_form.provider_id).map(|provider| {
            let task = providers::task_label(&provider.task).to_string();
            let voice = if providers::task_of(&provider.task).ok() == Some("speech") {
                Some(if provider.voice.trim().is_empty() {
                    "默认".to_string()
                } else {
                    provider.voice.clone()
                })
            } else {
                None
            };
            (task, voice)
        });
        if let Some((task, voice)) = usage {
            note(ui, &format!("用途：{task}"));
            if let Some(voice) = voice {
                note(ui, &format!("语音角色：{voice}"));
            }
        }
        let hint = options
            .iter()
            .find(|item| item.0 == self.bot_form.provider_id)
            .and_then(|item| {
                if item.2.is_empty() {
                    None
                } else {
                    Some(format!("使用提供方默认（{}）", item.2))
                }
            })
            .unwrap_or_else(|| "使用提供方默认".to_string());
        let known = self
            .providers
            .iter()
            .find(|item| item.id == self.bot_form.provider_id)
            .map(|item| item.models.clone())
            .unwrap_or_default();
        let choices = providers::model_choices(&known, &self.bot_form.model);
        let busy = self.job.is_some();
        let can_fetch = !busy && !self.bot_form.provider_id.is_empty();
        let mut fetch_models = false;
        setting_label(ui, "模型");
        let btn_width = 96.0;
        if choices.is_empty() {
            ui.horizontal(|ui| {
                let input_width = (ui.available_width() - btn_width - ui.spacing().item_spacing.x).max(160.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.bot_form.model)
                        .desired_width(input_width)
                        .margin(egui::Margin::symmetric(8, 6))
                        .hint_text("留空则使用提供方的默认模型"),
                );
                if ui.add_enabled(can_fetch, egui::Button::new("读取模型").min_size(egui::vec2(btn_width, 30.0))).clicked() {
                    fetch_models = true;
                }
            });
            if !self.bot_form.provider_id.is_empty() {
                note(ui, "点右侧「读取模型」拉取列表，这里就能直接选择");
            }
        } else {
            let mut picked = self.bot_form.model.clone();
            let shown = if picked.is_empty() { hint.clone() } else { picked.clone() };
            ui.horizontal(|ui| {
                let combo_width = (ui.available_width() - btn_width - ui.spacing().item_spacing.x).max(160.0);
                egui::ComboBox::from_id_salt("bot-model")
                    .selected_text(shown)
                    .width(combo_width)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut picked, String::new(), hint);
                        for name in &choices {
                            ui.selectable_value(&mut picked, name.clone(), name);
                        }
                    });
                if ui.add_enabled(can_fetch, egui::Button::new("读取模型").min_size(egui::vec2(btn_width, 30.0))).clicked() {
                    fetch_models = true;
                }
            });
            self.bot_form.model = picked;
        }
        if fetch_models {
            self.start_probe(ProbeKind::Models, false);
        }
        group_title(ui, "提示词");
        setting_label(ui, "系统提示词");
        ui.add(
            egui::TextEdit::multiline(&mut self.bot_form.prompt)
                .desired_rows(8)
                .desired_width(f32::INFINITY)
                .margin(egui::Margin::symmetric(8, 6))
                .hint_text("这个 Bot 的职责、语气和限制"),
        );
        group_title(ui, "文件夹");
        folder_field(ui, &mut self.bot_form.folder, "选择 Bot 的文件夹");
        note(ui, "保存后，单聊时这个 Bot 会读取这个文件夹，也可以把内容写进去。读到的文本会发给模型");
        group_title(ui, "联网搜索");
        ui.checkbox(&mut self.bot_form.search, "允许这个 Bot 搜索和打开网页");
        let search_providers = self
            .providers
            .iter()
            .filter(|item| providers::task_of(&item.task).ok() == Some("search"))
            .map(|item| (item.id.clone(), item.name.clone()))
            .collect::<Vec<_>>();
        let mut search_id = self.bot_form.search_provider_id.clone();
        let search_shown = search_providers
            .iter()
            .find(|(id, _)| id == &search_id)
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| "未选择".to_string());
        setting_label(ui, "搜索提供方");
        egui::ComboBox::from_id_salt("bot-search")
            .selected_text(search_shown)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut search_id, String::new(), "未选择");
                for (id, name) in &search_providers {
                    ui.selectable_value(&mut search_id, id.clone(), name);
                }
            });
        self.bot_form.search_provider_id = search_id;
        if self.bot_form.search && search_providers.is_empty() {
            note(ui, "先在模型提供方里添加一个搜索接口");
        }
        group_title(ui, "终端");
        terminal_picker(ui, "bot-terminal", &mut self.bot_form.terminal);
        note(ui, "单聊用这里的权限。关闭时没有终端。每次确认会弹出命令。直接允许会立刻执行。");
        group_title(ui, "MCP");
        ui.checkbox(&mut self.bot_form.mcp, "使用已启用的 MCP 服务");
        note(ui, "服务在左侧「模型提供方」下面配置。群聊也看这个开关。");
    }

    fn show_chat(&mut self, ui: &mut egui::Ui) {
        let name = self
            .bots
            .iter()
            .find(|item| item.id == self.chat_id)
            .map(|item| item.name.clone())
            .unwrap_or_else(|| "Bot".to_string());
        message_area(ui, "chat-messages", |ui| self.show_messages(ui, &name));
    }

    fn show_messages(&mut self, ui: &mut egui::Ui, bot_name: &str) {
        if self.messages.is_empty() && self.job.is_none() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new("从下面的输入框开始对话").color(MUTED));
            });
        }
        let rows: Vec<(String, String, String, String, u64, u64)> = self
            .messages
            .iter()
            .map(|message| {
                (
                    message.role.clone(),
                    message.content.clone(),
                    message.file.clone(),
                    attachment_names(&message.attachments),
                    message.input_tokens,
                    message.output_tokens,
                )
            })
            .collect();
        for (role, content, file, names, input_tokens, output_tokens) in rows {
            match role.as_str() {
                "user" => self.show_record(ui, Some("你"), &content, &file, &names, true, input_tokens, output_tokens),
                "assistant" => self.show_record(ui, Some(bot_name), &content, &file, "", false, input_tokens, output_tokens),
                _ => error_line(ui, &content),
            }
            ui.add_space(8.0);
        }
        if self.busy_for_bot() {
            let label = self.live_label(&self.chat_id, "");
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(label);
            });
        }
    }

    fn show_group(&mut self, ui: &mut egui::Ui) {
        message_area(ui, "group-messages", |ui| self.show_group_messages(ui));
    }

    fn show_group_settings(&mut self, ui: &mut egui::Ui) {
        let mut save = false;
        let mut cancel = false;
        let mut remove = false;
        sticky_header(ui, |ui| {
            ui.heading("群组设置");
            note(ui, "你的话会先记下来，Bot 再按加入顺序一个一个回复");
            ui.horizontal_wrapped(|ui| {
                save = primary_button(ui, "保存", true);
                if ui.button("取消").clicked() {
                    cancel = true;
                }
                if ui.button("删除群组").clicked() {
                    remove = true;
                }
            });
        });
        if save {
            match self.save_group() {
                Ok(()) => self.set_ok("已保存"),
                Err(err) => self.set_err(err),
            }
        }
        if cancel {
            self.group_name = self.group_name_base.clone();
            self.group_folder = self.group_folder_base.clone();
            self.group_terminal = self.group_terminal_base.clone();
            self.clear_notice();
        }
        if remove {
            if self.group_job(&self.group_id) {
                self.set_err("这个群组还在回复");
            } else {
                self.confirm = Some(Confirm::Group(self.group_id.clone()));
            }
        }
        sticky_body(ui, "group-settings", |ui| self.group_settings_body(ui));
    }

    fn group_settings_body(&mut self, ui: &mut egui::Ui) {
        group_title(ui, "常规");
        field(ui, "名字", &mut self.group_name, false, "例如：项目讨论");
        folder_field(ui, &mut self.group_folder, "选择群组的文件夹");
        note(ui, "保存后，群里的 Bot 会读取这个文件夹，也可以把内容写进去。读到的文本会发给模型");
        group_title(ui, "终端");
        terminal_picker(ui, "group-terminal", &mut self.group_terminal);
        note(ui, "群里的终端只看这里，不看 Bot 自己的权限。");

        let member_ids = self
            .groups
            .iter()
            .find(|group| group.id == self.group_id)
            .map(|group| group.bot_ids.clone())
            .unwrap_or_default();
        let choices = self
            .bots
            .iter()
            .filter(|bot| !member_ids.contains(&bot.id))
            .map(|bot| {
                let detail = if bot.model.is_empty() {
                    self.providers
                        .iter()
                        .find(|item| item.id == bot.provider_id)
                        .map(|item| item.name.clone())
                        .unwrap_or_default()
                } else {
                    bot.model.clone()
                };
                (bot.id.clone(), bot.name.clone(), detail)
            })
            .collect::<Vec<_>>();
        group_title(ui, &format!("成员（{} / 12）", member_ids.len()));
        if member_ids.is_empty() {
            note(ui, "还没有 Bot");
        }
        let mut kick = None;
        for (index, id) in member_ids.iter().enumerate() {
            let name = self.bot_label(id);
            egui::Frame::NONE
                .fill(CARD)
                .stroke(egui::Stroke::new(1.0_f32, BORDER))
                .corner_radius(egui::CornerRadius::same(5))
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(format!("{}", index + 1)).color(MUTED));
                        ui.label(egui::RichText::new(&name).color(TEXT));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("踢出").clicked() {
                                kick = Some(id.clone());
                            }
                        });
                    });
                });
        }
        ui.add_space(6.0);
        let mut join_id = None;
        let full = member_ids.len() >= 12;
        if self.bots.is_empty() {
            note(ui, "先保存一个 Bot，才能加入群组");
        } else if choices.is_empty() {
            note(ui, "保存的 Bot 都已经在群里");
        } else if full {
            note(ui, "群组成员已达到 12 个上限");
        } else {
            let mut enter_pressed = false;
            ui.horizontal(|ui| {
                let clear_w = if self.join_search.is_empty() { 0.0 } else { 64.0 + ui.spacing().item_spacing.x };
                let search_w = (ui.available_width() - clear_w).max(180.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.join_search)
                        .desired_width(search_w)
                        .margin(egui::Margin::symmetric(8, 6))
                        .hint_text("搜索 Bot 名称或模型添加…"),
                );
                if resp.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                    enter_pressed = true;
                }
                if !self.join_search.is_empty() && ui.button("清空").clicked() {
                    self.join_search.clear();
                }
            });
            let query = self.join_search.trim().to_lowercase();
            let filtered = choices
                .iter()
                .filter(|(_, name, detail)| {
                    query.is_empty()
                        || name.to_lowercase().contains(&query)
                        || detail.to_lowercase().contains(&query)
                })
                .collect::<Vec<_>>();
            if enter_pressed && filtered.len() == 1 {
                join_id = Some(filtered[0].0.clone());
            }
            if filtered.is_empty() {
                note(ui, "没有匹配的未加入 Bot");
            } else {
                egui::Frame::NONE
                    .fill(INPUT_BG)
                    .stroke(egui::Stroke::new(1.0_f32, INPUT_BORDER))
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("group-join-candidates")
                            .max_height(190.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for (id, name, detail) in &filtered {
                                    ui.horizontal(|ui| {
                                        ui.label(egui::RichText::new(name).color(BRIGHT));
                                        if !detail.is_empty() {
                                            ui.label(egui::RichText::new(detail).size(13.0).color(MUTED));
                                        }
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if ui.small_button("加入").clicked() {
                                                join_id = Some(id.clone());
                                            }
                                        });
                                    });
                                }
                            });
                    });
            }
        }
        if let Some(bot_id) = join_id {
            self.join_bot_by_id(&bot_id);
        }
        if let Some(bot_id) = kick {
            self.kick_bot(&bot_id);
        }
    }

    fn show_group_messages(&mut self, ui: &mut egui::Ui) {
        if self.group_messages.is_empty() && self.group_speaker().is_none() {
            ui.add_space(24.0);
            let empty = self.groups.iter().find(|group| group.id == self.group_id).map_or(true, |group| group.bot_ids.is_empty());
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new("从下面的输入框开始说话").color(MUTED));
                if empty {
                    ui.label(egui::RichText::new("群里还没有 Bot，到「设置」标签里加入").color(MUTED));
                }
            });
        }
        let rows: Vec<(String, String, String, String, String, u64, u64)> = self
            .group_messages
            .iter()
            .map(|message| {
                (
                    message.role.clone(),
                    message.content.clone(),
                    message.file.clone(),
                    message.speaker_id.clone(),
                    attachment_names(&message.attachments),
                    message.input_tokens,
                    message.output_tokens,
                )
            })
            .collect();
        for (role, content, file, speaker, names, input_tokens, output_tokens) in rows {
            match role.as_str() {
                "user" => self.show_record(ui, Some("你"), &content, &file, &names, true, input_tokens, output_tokens),
                "assistant" => {
                    let name = self.bot_label(&speaker);
                    self.show_record(ui, Some(&name), &content, &file, "", false, input_tokens, output_tokens);
                }
                _ => {
                    let text = if speaker.is_empty() {
                        content
                    } else {
                        format!("{}：{content}", self.bot_label(&speaker))
                    };
                    error_line(ui, &text);
                }
            }
            ui.add_space(8.0);
        }
        if let Some(bot_id) = self.group_speaker() {
            let name = self.bot_label(&bot_id);
            let label = self.live_label(&bot_id, &name);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(label);
            });
        }
    }

    fn live_label(&self, bot_id: &str, name: &str) -> String {
        if self.permit_tx.is_some() {
            return if name.is_empty() { "等待确认命令…".into() } else { format!("{name} 等待确认命令…") };
        }
        if !self.work_status.is_empty() {
            return if name.is_empty() { self.work_status.clone() } else { format!("{name} {}", self.work_status) };
        }
        working_label(self.provider_task(bot_id), name)
    }

    fn show_record(
        &mut self,
        ui: &mut egui::Ui,
        caption: Option<&str>,
        text: &str,
        file: &str,
        names: &str,
        mine: bool,
        input_tokens: u64,
        output_tokens: u64,
    ) {
        let image = if is_picture(file) { self.texture_for(ui.ctx(), file).ok() } else { None };
        let file_owned = file.to_string();
        let store = self.store.clone();
        let mut open_error = None;
        bubble(ui, caption, text, mine, |ui| {
            if let Some((id, size)) = image {
                ui.add_space(4.0);
                ui.add(egui::Image::new(egui::load::SizedTexture::new(id, fit_media(size))));
            }
            if !names.is_empty() {
                ui.add_space(4.0);
                ui.label(egui::RichText::new(format!("附件 {names}")).size(13.0).color(MUTED));
            }
            if !file_owned.is_empty() {
                ui.add_space(4.0);
                if ui.small_button(open_label(&file_owned)).clicked() {
                    if let Err(err) = media::open_saved(&store, &file_owned) {
                        open_error = Some(err);
                    }
                }
            }
        });
        if let Some(err) = open_error {
            self.set_err(err);
        }
        if !mine {
            if let Some(line) = usage::label(input_tokens, output_tokens) {
                ui.label(egui::RichText::new(line).size(12.5).color(MUTED));
            }
        }
    }

    fn texture_for(&mut self, ctx: &egui::Context, rel: &str) -> Result<(egui::TextureId, egui::Vec2), String> {
        if let Some(handle) = self.textures.get(rel) {
            return Ok((handle.id(), handle.size_vec2()));
        }
        let bytes = self.store.read_file(rel)?;
        let (width, height, rgba) = media::decode_rgba(&bytes)?;
        let image = egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
        let handle = ctx.load_texture(rel, image, egui::TextureOptions::LINEAR);
        let shown = (handle.id(), handle.size_vec2());
        self.textures.insert(rel.to_string(), handle);
        Ok(shown)
    }

    fn provider_task(&self, bot_id: &str) -> &'static str {
        let task = self
            .bots
            .iter()
            .find(|bot| bot.id == bot_id)
            .and_then(|bot| self.providers.iter().find(|item| item.id == bot.provider_id))
            .map(|item| item.task.as_str())
            .unwrap_or("");
        match task {
            "image" => "image",
            "speech" => "speech",
            "video" => "video",
            _ => "chat",
        }
    }

    fn composer(&mut self, ui: &mut egui::Ui) {
        let mut send = false;
        let busy = self.job.is_some();
        let focus = self.focus_input;
        let in_group = self.panel == Panel::Group;
        let hint = if in_group {
            "对群组说一句，@ 点名，Enter 发送".to_string()
        } else {
            match self.provider_task(&self.chat_id) {
                "image" => "描述要生成的图片，Enter 发送",
                "speech" => "输入要朗读的文字，Enter 发送",
                "video" => "描述要生成的视频，Enter 发送",
                _ => "输入消息，Enter 发送",
            }
            .to_string()
        };
        let names = if in_group { self.group_member_names() } else { Vec::new() };
        let picker = if in_group && self.mention_focused && !busy {
            mention::picker(&self.input, self.mention_cursor, &names)
        } else {
            None
        };
        let outer = egui::Frame::NONE.fill(EDITOR_BG).inner_margin(egui::Margin { left: 20, right: 20, top: 8, bottom: 14 });
        egui::TopBottomPanel::bottom("composer")
            .frame(outer)
            .resizable(false)
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                let can_attach = in_group || self.provider_task(&self.chat_id) == "chat";
                if can_attach {
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(!busy && self.pending_files.len() < 4, egui::Button::new("添加文件")).clicked() {
                            self.pick_attachments();
                        }
                        let mut drop_at = None;
                        for (index, (name, _)) in self.pending_files.iter().enumerate() {
                            if ui.small_button(format!("{name} ×")).clicked() {
                                drop_at = Some(index);
                            }
                        }
                        if let Some(index) = drop_at {
                            self.pending_files.remove(index);
                        }
                    });
                }
                let focused = ui.memory(|memory| memory.has_focus(egui::Id::new("composer-input")));
                let input_frame = egui::Frame::NONE
                    .fill(INPUT_BG)
                    .stroke(egui::Stroke::new(1.0_f32, if focused { ACCENT } else { INPUT_BORDER }))
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let width = (ui.available_width() - 72.0).max(120.0);
                            let output = egui::TextEdit::singleline(&mut self.input)
                                .id(egui::Id::new("composer-input"))
                                .interactive(!busy)
                                .frame(false)
                                .font(egui::FontId::proportional(15.5))
                                .text_color(egui::Color32::WHITE)
                                .desired_width(width)
                                .hint_text(&hint)
                                .show(ui);
                            if focus {
                                output.response.request_focus();
                            }
                            self.mention_cursor = output
                                .cursor_range
                                .map(|range| range.primary.ccursor.index)
                                .unwrap_or_else(|| self.input.chars().count());
                            self.mention_focused = output.response.has_focus();
                            if output.response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                                send = true;
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let can_send = !busy && (!self.input.trim().is_empty() || !self.pending_files.is_empty());
                                if primary_button(ui, "发送", can_send) {
                                    send = true;
                                }
                            });
                        });
                    });
                if let Some(picker) = picker.as_ref() {
                    if let Some(name) = show_mention_menu(ui, input_frame.response.rect, &picker.names) {
                        let (text, cursor) = mention::apply(&self.input, picker.at, picker.end, &name);
                        self.input = text;
                        let id = egui::Id::new("composer-input");
                        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                            let range = egui::text::CCursorRange::one(egui::text::CCursor::new(cursor));
                            state.cursor.set_char_range(Some(range));
                            state.store(ui.ctx(), id);
                        }
                        ui.memory_mut(|mem| mem.request_focus(id));
                        self.mention_cursor = cursor;
                        self.mention_focused = true;
                    }
                }
            });
        if focus {
            self.focus_input = false;
        }
        if send {
            if in_group {
                self.send_group();
            } else {
                self.send_chat();
            }
        }
    }

    fn group_member_names(&self) -> Vec<String> {
        let Some(group) = self.groups.iter().find(|group| group.id == self.group_id) else {
            return Vec::new();
        };
        group
            .bot_ids
            .iter()
            .filter_map(|id| self.bots.iter().find(|bot| &bot.id == id).map(|bot| bot.name.clone()))
            .collect()
    }
}

/// 输入框正上方的紧凑名单。按下就写入：等松手的话，输入框会先失焦，名单已经没了。
fn show_mention_menu(ui: &egui::Ui, anchor: egui::Rect, names: &[String]) -> Option<String> {
    let mut chosen = None;
    let pressed = ui.input(|input| input.pointer.primary_pressed());
    let pointer = ui.input(|input| input.pointer.latest_pos());
    let mut pos = anchor.left_top();
    if let Some(to_global) = ui.ctx().layer_transform_to_global(ui.layer_id()) {
        pos = to_global * pos;
    }
    pos.y -= 4.0;
    egui::Area::new(egui::Id::new("mention-menu"))
        .order(egui::Order::Foreground)
        .interactable(true)
        .fade_in(false)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(pos)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(CARD)
                .stroke(egui::Stroke::new(1.0_f32, INPUT_BORDER))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::same(4))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        for name in names {
                            let galley = ui.painter().layout_no_wrap(
                                format!("@{name}"),
                                egui::FontId::proportional(13.0),
                                egui::Color32::WHITE,
                            );
                            let size = egui::vec2(galley.size().x + 16.0, (galley.size().y + 8.0).max(22.0));
                            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                            let hot = pointer.is_some_and(|pos| rect.contains(pos));
                            if hot {
                                ui.painter().rect_filled(rect, 4.0, INPUT_BG);
                            }
                            let text_pos = egui::pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0);
                            ui.painter().galley(text_pos, galley, egui::Color32::WHITE);
                            if pressed && hot {
                                chosen = Some(name.clone());
                            }
                        }
                    });
                });
        });
    chosen
}

impl App {
    fn preset_buttons(&mut self, ui: &mut egui::Ui) {
        let mut chosen: Option<&'static str> = None;
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new("预设").color(BRIGHT))
            .id_salt(("provider-presets", self.provider_form.id.clone()))
            .default_open(self.provider_form.id.is_empty())
            .show(ui, |ui| {
                for group in ["云端 API", "本地", "生图、语音、视频", "搜索"] {
                    note(ui, group);
                    ui.horizontal_wrapped(|ui| {
                        for preset in providers::presets().iter().filter(|item| item.group == group) {
                            if ui.small_button(preset.name).clicked() {
                                chosen = Some(preset.name);
                            }
                        }
                    });
                }
            });
        if let Some(name) = chosen {
            if let Some(preset) = providers::presets().iter().find(|item| item.name == name) {
                providers::apply_preset(&mut self.provider_form, preset);
                self.models = self.provider_form.models.clone();
            }
        }
    }

    fn form_buttons(&mut self, ui: &mut egui::Ui, provider: bool) {
        ui.add_space(4.0);
        let busy = self.job.is_some();
        let mut save = false;
        let mut cancel = false;
        let mut remove = false;
        let mut test = false;
        let saved = if provider {
            !self.provider_form.id.is_empty()
        } else {
            !self.bot_form.id.is_empty()
        };
        ui.horizontal_wrapped(|ui| {
            if primary_button(ui, "保存", true) {
                save = true;
            }
            if provider && ui.add_enabled(!busy, egui::Button::new("测试连接")).clicked() {
                test = true;
            }
            if ui.button("取消").clicked() {
                cancel = true;
            }
            if saved && ui.button("删除").clicked() {
                remove = true;
            }
        });
        if save {
            match if provider { self.save_provider() } else { self.save_bot() } {
                Ok(()) => self.set_ok("已保存"),
                Err(err) => self.set_err(err),
            }
        }
        if test {
            self.start_probe(ProbeKind::Test, true);
        }
        if cancel {
            self.abandon();
        }
        if remove {
            self.confirm = Some(if provider {
                Confirm::Provider(self.provider_form.id.clone())
            } else {
                Confirm::Bot(self.bot_form.id.clone())
            });
        }
    }

    fn model_chips(&mut self, ui: &mut egui::Ui) {
        if self.models.is_empty() {
            return;
        }
        let models = self.models.iter().take(40).cloned().collect::<Vec<_>>();
        let total = self.models.len();
        let mut picked = None;
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new(format!("模型列表（{total}）")).color(BRIGHT))
            .id_salt(("provider-models", self.provider_form.id.clone()))
            .default_open(true)
            .show(ui, |ui| {
                note(ui, "点一个模型名，填入默认模型");
                ui.horizontal_wrapped(|ui| {
                    for model in &models {
                        if ui.small_button(model).clicked() {
                            picked = Some(model.clone());
                        }
                    }
                });
                if total > models.len() {
                    note(ui, &format!("还有 {} 个未显示", total - models.len()));
                }
            });
        if let Some(model) = picked {
            self.provider_form.model = model;
        }
    }

    fn permit_dialog(&mut self, ctx: &egui::Context) {
        if self.permit_tx.is_none() {
            return;
        }
        let command = self.permit_command.clone();
        let mut open = true;
        let mut answer = None;
        egui::Window::new("确认命令")
            .collapsible(false)
            .resizable(true)
            .default_width(520.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("要执行这条命令吗？");
                ui.add_space(4.0);
                egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                    ui.label(egui::RichText::new(&command).monospace());
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if primary_button(ui, "允许", true) {
                        answer = Some(true);
                    }
                    if ui.button("拒绝").clicked() {
                        answer = Some(false);
                    }
                });
            });
        if !open {
            answer = Some(false);
        }
        if let Some(allow) = answer {
            self.answer_permit(allow);
        }
    }

    fn answer_permit(&mut self, allow: bool) {
        if let Some(tx) = self.permit_tx.take() {
            let _ = tx.send(allow);
        }
        self.permit_command.clear();
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.confirm.clone() else {
            return;
        };
        let mut open = true;
        egui::Window::new("确认删除")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(match &confirm {
                    Confirm::Provider(_) => "删除这个模型提供方？已保存的密钥会一起去掉。",
                    Confirm::Bot(_) => "删除这个 Bot 和它的对话？它也会离开所有群组。指定的文件夹不会删除。",
                    Confirm::Group(_) => "删除这个群组、里面的对话和放入的文件？指定的文件夹不会删除。",
                    Confirm::Chat(_) => "删除和这个 Bot 的全部对话？记录会从本机去掉，Bot 还在。",
                    Confirm::Mcp(_) => "删除这个 MCP 服务？正在使用它的对话会在下次调用时看不到这些工具。",
                    Confirm::Trigger(_) => "删除这个触发器？已经发出的对话还在。",
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if danger_button(ui, "删除") {
                        self.perform_delete(&confirm);
                    }
                    if ui.button("取消").clicked() {
                        self.confirm = None;
                    }
                });
            });
        if !open {
            self.confirm = None;
        }
    }

    fn send_chat(&mut self) {
        if self.job.is_some() {
            return;
        }
        let text = self.input.trim().to_string();
        if text.is_empty() && self.pending_files.is_empty() {
            return;
        }
        let bot_id = self.chat_id.clone();
        if bot_id.is_empty() {
            return;
        }
        let files = std::mem::take(&mut self.pending_files);
        let prepared = match chat::prepare_with(&self.store, &bot_id, &text, &files) {
            Ok(prepared) => prepared,
            Err(err) => {
                self.pending_files = files;
                self.set_err(err);
                return;
            }
        };
        self.input.clear();
        self.messages = chat::load(&self.store, &bot_id).unwrap_or_default();
        let rx = spawn_work(move |status, confirm| chat::run_with(prepared, http_client::send, status, confirm));
        self.work_status.clear();
        self.job = Some(Job::Chat { bot_id, rx });
        self.clear_notice();
    }

    fn pick_attachments(&mut self) {
        let Some(paths) = rfd::FileDialog::new()
            .set_title("添加文件")
            .add_filter("图片和文档", &["png", "jpg", "jpeg", "gif", "webp", "pdf", "docx", "txt", "md", "csv", "json"])
            .pick_files()
        else {
            return;
        };
        for path in paths {
            if self.pending_files.len() >= 4 {
                self.set_err("一次最多添加 4 个文件");
                break;
            }
            let name = path.file_name().and_then(|item| item.to_str()).unwrap_or("file").to_string();
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.set_err(format!("无法读取文件：{err}"));
                    continue;
                }
            };
            if let Err(err) = crate::documents::accept(&name, bytes.len() as u64) {
                self.set_err(err);
                continue;
            }
            self.pending_files.push((name, bytes));
        }
    }

    fn start_probe(&mut self, kind: ProbeKind, from_provider_form: bool) {
        if self.job.is_some() {
            self.set_err("上一个请求还在进行");
            return;
        }
        let (provider, provider_id) = if from_provider_form {
            match providers::validate(self.provider_form.clone()) {
                Ok(provider) => {
                    let id = if provider.id.is_empty() { None } else { Some(provider.id.clone()) };
                    (provider, id)
                }
                Err(err) => {
                    self.set_err(err);
                    return;
                }
            }
        } else if let Some(provider) = self.providers.iter().find(|item| item.id == self.bot_form.provider_id).cloned() {
            let id = Some(provider.id.clone());
            (provider, id)
        } else {
            self.set_err("请先选择模型提供方");
            return;
        };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = providers::test_provider_with(&provider, http_client::send);
            let _ = tx.send(result);
        });
        self.job = Some(Job::Probe { kind, provider_id, rx });
        self.set_ok(match kind {
            ProbeKind::Test => "正在测试连接…",
            ProbeKind::Models => "正在读取模型…",
        });
    }

    fn navigate(&mut self, nav: Nav) {
        if self.same_target(&nav) && !self.dirty() {
            return;
        }
        if self.dirty() {
            if let Err(err) = self.save_current() {
                self.set_err(err);
                return;
            }
        }
        self.clear_notice();
        self.models.clear();
        self.view = View::Main;
        self.activity = match nav {
            Nav::NewProvider | Nav::NewSearch | Nav::Provider(_) | Nav::NewMcp | Nav::Mcp(_) => Activity::Providers,
            Nav::NewBot | Nav::Bot(_) => Activity::Bots,
            Nav::NewTrigger | Nav::Trigger(_) => Activity::Triggers,
            Nav::Chat(_) | Nav::Group(_) | Nav::NewGroup if self.activity == Activity::Explorer => Activity::Explorer,
            Nav::Chat(_) | Nav::Group(_) | Nav::NewGroup => Activity::Talk,
        };
        match nav {
            Nav::NewProvider => {
                let draft = Provider::draft("openai");
                self.provider_form = draft.clone();
                self.provider_base = draft;
                self.panel = Panel::Provider;
            }
            Nav::NewSearch => {
                let mut draft = Provider::draft("brave");
                draft.task = "search".into();
                self.provider_form = draft.clone();
                self.provider_base = draft;
                self.models.clear();
                self.panel = Panel::Provider;
            }
            Nav::NewBot => {
                let draft = Bot::draft();
                self.bot_form = draft.clone();
                self.bot_base = draft;
                self.panel = Panel::Bot;
            }
            Nav::Provider(id) => {
                if let Some(provider) = self.providers.iter().find(|item| item.id == id).cloned() {
                    self.models = provider.models.clone();
                    self.provider_form = provider.clone();
                    self.provider_base = provider;
                    self.panel = Panel::Provider;
                }
            }
            Nav::Bot(id) => {
                if let Some(bot) = self.bots.iter().find(|item| item.id == id).cloned() {
                    self.bot_form = bot.clone();
                    self.bot_base = bot;
                    self.panel = Panel::Bot;
                }
            }
            Nav::NewMcp => {
                self.fill_mcp(mcp::draft());
                self.panel = Panel::Mcp;
            }
            Nav::Mcp(id) => {
                if let Some(server) = self.mcp_servers.iter().find(|item| item.id == id).cloned() {
                    self.fill_mcp(server);
                    self.panel = Panel::Mcp;
                }
            }
            Nav::NewTrigger => {
                let draft = trigger::draft();
                self.trigger_form = draft.clone();
                self.trigger_base = draft;
                self.panel = Panel::Trigger;
            }
            Nav::Trigger(id) => {
                if let Some(item) = self.triggers.iter().find(|item| item.id == id).cloned() {
                    self.trigger_form = item.clone();
                    self.trigger_base = item;
                    self.panel = Panel::Trigger;
                }
            }
            Nav::Chat(id) => {
                if self.bots.iter().any(|item| item.id == id) {
                    self.chat_id = id.clone();
                    self.messages = chat::load(&self.store, &id).unwrap_or_default();
                    self.input.clear();
                    self.pending_files.clear();
                    self.focus_input = true;
                    self.panel = Panel::Chat;
                    let folder = self.bots.iter().find(|item| item.id == id).map(|item| item.folder.clone()).unwrap_or_default();
                    self.reset_browse();
                    self.reload_browse(&folder);
                }
            }
            Nav::NewGroup => match group::unused_name(&self.store).and_then(|name| group::create(&self.store, &name)) {
                Ok(group) => match group::list(&self.store) {
                    Ok(groups) => {
                        self.groups = groups;
                        self.enter_group(&group.id);
                        if self.notice.is_empty() {
                            self.set_ok("已创建群组");
                        }
                    }
                    Err(err) => self.set_err(err),
                },
                Err(err) => self.set_err(err),
            },
            Nav::Group(id) => self.enter_group(&id),
        }
    }

    fn same_target(&self, nav: &Nav) -> bool {
        match nav {
            Nav::Provider(id) => self.panel == Panel::Provider && self.provider_form.id == *id,
            Nav::Bot(id) => self.panel == Panel::Bot && self.bot_form.id == *id,
            Nav::Chat(id) => self.panel == Panel::Chat && self.chat_id == *id,
            Nav::Group(id) => self.panel == Panel::Group && self.group_id == *id,
            Nav::Mcp(id) => self.panel == Panel::Mcp && self.mcp_form.id == *id,
            Nav::Trigger(id) => self.panel == Panel::Trigger && self.trigger_form.id == *id,
            Nav::NewProvider | Nav::NewSearch | Nav::NewBot | Nav::NewGroup | Nav::NewMcp | Nav::NewTrigger => false,
        }
    }

    fn save_current(&mut self) -> Result<(), String> {
        match self.panel {
            Panel::Provider => self.save_provider(),
            Panel::Bot => self.save_bot(),
            Panel::Group => self.save_group(),
            Panel::Mcp => self.save_mcp(),
            Panel::Trigger => self.save_trigger(),
            Panel::Home | Panel::Chat => Ok(()),
        }
    }

    fn save_provider(&mut self) -> Result<(), String> {
        let saved = providers::upsert(&self.store, self.provider_form.clone())?;
        self.providers = providers::list(&self.store)?;
        self.provider_form = saved.clone();
        self.provider_base = saved;
        Ok(())
    }

    fn show_mcp(&mut self, ui: &mut egui::Ui) {
        let mut save = false;
        let mut cancel = false;
        let mut remove = false;
        sticky_header(ui, |ui| {
            ui.heading(if self.mcp_form.id.is_empty() { "添加 MCP 服务" } else { "MCP 服务" });
            ui.horizontal_wrapped(|ui| {
                save = primary_button(ui, "保存", true);
                if ui.button("取消").clicked() {
                    cancel = true;
                }
                if !self.mcp_form.id.is_empty() && ui.button("删除").clicked() {
                    remove = true;
                }
            });
        });
        if save {
            match self.save_mcp() {
                Ok(()) => self.set_ok("已保存"),
                Err(err) => self.set_err(err),
            }
        }
        if cancel {
            self.abandon();
        }
        if remove {
            self.confirm = Some(Confirm::Mcp(self.mcp_form.id.clone()));
        }
        sticky_body(ui, "mcp-form", |ui| self.mcp_form_body(ui));
    }

    fn mcp_form_body(&mut self, ui: &mut egui::Ui) {
        group_title(ui, "常规");
        field(ui, "名字", &mut self.mcp_form.name, false, "例如：文件服务");
        field(ui, "命令", &mut self.mcp_form.command, false, "例如：npx 或一个可执行文件");
        setting_label(ui, "参数");
        ui.add(
            egui::TextEdit::multiline(&mut self.mcp_args)
                .desired_rows(4)
                .desired_width(f32::INFINITY)
                .hint_text("一行一个参数"),
        );
        setting_label(ui, "环境变量");
        ui.add(
            egui::TextEdit::multiline(&mut self.mcp_env)
                .desired_rows(4)
                .desired_width(f32::INFINITY)
                .hint_text("一行一个，写成 名字=值。不会写入模型密钥"),
        );
        ui.checkbox(&mut self.mcp_form.enabled, "启用");
        note(ui, "只支持本机 stdio。Bot 打开 MCP 开关后，下次说话会启动已启用的服务。");
    }

    fn fill_mcp(&mut self, server: Server) {
        self.mcp_args = server.args.join("\n");
        self.mcp_env = server.env.iter().map(|(key, value)| format!("{key}={value}")).collect::<Vec<_>>().join("\n");
        self.mcp_args_base = self.mcp_args.clone();
        self.mcp_env_base = self.mcp_env.clone();
        self.mcp_base = server.clone();
        self.mcp_form = server;
    }

    fn save_mcp(&mut self) -> Result<(), String> {
        let mut server = self.mcp_form.clone();
        server.args = self.mcp_args.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_string).collect();
        server.env.clear();
        for line in self.mcp_env.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err("环境变量要写成 名字=值".into());
            };
            server.env.insert(key.trim().to_string(), value.to_string());
        }
        let saved = mcp::upsert(&self.store, server)?;
        self.mcp_servers = mcp::load(&self.store)?;
        self.fill_mcp(saved);
        Ok(())
    }

    fn show_trigger(&mut self, ui: &mut egui::Ui) {
        let mut save = false;
        let mut cancel = false;
        let mut remove = false;
        let mut go_nav = None;
        sticky_header(ui, |ui| {
            ui.heading(if self.trigger_form.id.is_empty() { "新建触发器" } else { "触发器" });
            ui.horizontal_wrapped(|ui| {
                save = primary_button(ui, "保存", true);
                if ui.button("取消").clicked() {
                    cancel = true;
                }
                if !self.trigger_form.id.is_empty() && ui.button("删除").clicked() {
                    remove = true;
                }
            });
            let open = match &self.trigger_form.action {
                Action::TalkToBot { bot_id, .. } if self.bots.iter().any(|bot| bot.id == *bot_id) => {
                    Some(("打开这个对话", Nav::Chat(bot_id.clone())))
                }
                Action::TalkInGroup { group_id, .. } if self.groups.iter().any(|group| group.id == *group_id) => {
                    Some(("打开这个群组", Nav::Group(group_id.clone())))
                }
                Action::TalkToBot { .. } | Action::TalkInGroup { .. } => None,
            };
            if let Some((label, nav)) = open {
                if ui.link(label).clicked() {
                    go_nav = Some(nav);
                }
            }
        });
        if let Some(nav) = go_nav {
            self.navigate(nav);
            return;
        }
        if save {
            match self.save_trigger() {
                Ok(()) => self.set_ok("已保存"),
                Err(err) => self.set_err(err),
            }
        }
        if cancel {
            self.abandon();
        }
        if remove {
            self.confirm = Some(Confirm::Trigger(self.trigger_form.id.clone()));
        }
        sticky_body(ui, "trigger-form", |ui| self.trigger_form_body(ui));
    }

    fn trigger_form_body(&mut self, ui: &mut egui::Ui) {
        group_title(ui, "常规");
        field(ui, "名字", &mut self.trigger_form.name, false, "例如：早报");
        ui.checkbox(&mut self.trigger_form.enabled, "启用");
        note(ui, &trigger::summary(&self.trigger_form, trigger::local_now()));
        group_title(ui, "事件");
        let current_event = trigger::event_kind(&self.trigger_form.event).to_string();
        let mut picked_event = current_event.clone();
        setting_label(ui, "种类");
        egui::ComboBox::from_id_salt("trigger-event")
            .selected_text(trigger::event_label(&current_event))
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for (kind, _) in trigger::event_kinds() {
                    ui.selectable_value(&mut picked_event, (*kind).to_string(), trigger::event_label(kind));
                }
            });
        if picked_event != current_event {
            trigger::set_event_kind(&mut self.trigger_form.event, &picked_event);
        }
        match &mut self.trigger_form.event {
            trigger::Event::LocalTime { hour, minute } => {
                setting_label(ui, "时间");
                ui.horizontal(|ui| {
                    ui.label("时");
                    ui.add(egui::DragValue::new(hour).range(0u8..=23));
                    ui.label("分");
                    ui.add(egui::DragValue::new(minute).range(0u8..=59));
                });
                note(ui, "程序开着时，本地时间到达这一分钟就说一次，同一天不重复。错过了就等下一天。");
            }
            trigger::Event::Countdown { seconds } => {
                setting_label(ui, "秒数");
                ui.add(egui::DragValue::new(seconds).range(1u64..=trigger::MAX_SECONDS).speed(10.0));
                note(ui, "从保存并启用时开始计时。到点说一次，然后自动关闭。再次启用会重新计时。");
            }
        }
        group_title(ui, "行为");
        let current_action = trigger::action_kind(&self.trigger_form.action).to_string();
        let mut picked_action = current_action.clone();
        setting_label(ui, "种类");
        egui::ComboBox::from_id_salt("trigger-action")
            .selected_text(trigger::action_label(&current_action))
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for (kind, _) in trigger::action_kinds() {
                    ui.selectable_value(&mut picked_action, (*kind).to_string(), trigger::action_label(kind));
                }
            });
        if picked_action != current_action {
            trigger::set_action_kind(&mut self.trigger_form.action, &picked_action);
        }
        let bots = self.bots.iter().map(|bot| (bot.id.clone(), bot.name.clone())).collect::<Vec<_>>();
        let groups = self.groups.iter().map(|group| (group.id.clone(), group.name.clone())).collect::<Vec<_>>();
        match &mut self.trigger_form.action {
            Action::TalkToBot { bot_id, text } => {
                let shown = bots
                    .iter()
                    .find(|(id, _)| id == bot_id)
                    .map(|(_, name)| name.clone())
                    .unwrap_or_else(|| if bot_id.is_empty() { "未选择".to_string() } else { "Bot 已删除".to_string() });
                setting_label(ui, "Bot");
                let mut selected = bot_id.clone();
                egui::ComboBox::from_id_salt("trigger-bot")
                    .selected_text(shown)
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut selected, String::new(), "未选择");
                        for (id, name) in &bots {
                            ui.selectable_value(&mut selected, id.clone(), name);
                        }
                    });
                if selected != *bot_id {
                    *bot_id = selected;
                }
                setting_label(ui, "要说的话");
                ui.add(
                    egui::TextEdit::multiline(text)
                        .desired_rows(5)
                        .desired_width(f32::INFINITY)
                        .hint_text("这句话会记在和这个 Bot 的单聊里"),
                );
            }
            Action::TalkInGroup { group_id, text } => {
                let shown = groups
                    .iter()
                    .find(|(id, _)| id == group_id)
                    .map(|(_, name)| name.clone())
                    .unwrap_or_else(|| if group_id.is_empty() { "未选择".to_string() } else { "群组已删除".to_string() });
                setting_label(ui, "群组");
                let mut selected = group_id.clone();
                egui::ComboBox::from_id_salt("trigger-group")
                    .selected_text(shown)
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut selected, String::new(), "未选择");
                        for (id, name) in &groups {
                            ui.selectable_value(&mut selected, id.clone(), name);
                        }
                    });
                if selected != *group_id {
                    *group_id = selected;
                }
                setting_label(ui, "要说的话");
                ui.add(
                    egui::TextEdit::multiline(text)
                        .desired_rows(5)
                        .desired_width(f32::INFINITY)
                        .hint_text("没点名时，群里的 Bot 都会回复"),
                );
            }
        }
    }

    fn save_trigger(&mut self) -> Result<(), String> {
        let baseline = if self.trigger_form.id.is_empty() { None } else { Some(self.trigger_base.clone()) };
        let saved = trigger::upsert(&self.store, self.trigger_form.clone(), baseline.as_ref(), trigger::local_now())?;
        self.triggers = trigger::list(&self.store)?;
        self.trigger_form = saved.clone();
        self.trigger_base = saved;
        Ok(())
    }

    fn tick_triggers(&mut self, ctx: &egui::Context) {
        if let Some(wait) = trigger::wake_after(&self.triggers) {
            ctx.request_repaint_after(Duration::from_secs(wait));
            if trigger::tick(&mut self.triggers, trigger::local_now()) {
                if let Err(err) = trigger::save(&self.store, &self.triggers) {
                    self.set_err(err);
                    if let Ok(items) = trigger::list(&self.store) {
                        self.triggers = items;
                    }
                    self.sync_open_trigger();
                    return;
                }
            }
        }
        if self.job.is_none() {
            self.launch_pending();
        }
        self.sync_open_trigger();
    }

    fn sync_open_trigger(&mut self) {
        if self.panel != Panel::Trigger || self.dirty() || self.trigger_form.id.is_empty() {
            return;
        }
        if let Some(saved) = self.triggers.iter().find(|item| item.id == self.trigger_form.id).cloned() {
            self.trigger_form = saved.clone();
            self.trigger_base = saved;
        }
    }

    fn launch_pending(&mut self) {
        let ids = trigger::pending_ids(&self.triggers);
        for id in ids {
            if self.job.is_some() {
                return;
            }
            match self.launch_trigger(&id) {
                Ok(true) => return,
                Ok(false) => {}
                Err(err) => self.set_err(err),
            }
        }
    }

    /// 把已经到点的这句话送出去。返回是否因此开始了网络请求。
    fn launch_trigger(&mut self, id: &str) -> Result<bool, String> {
        let Some(trigger) = self.triggers.iter().find(|item| item.id == id).cloned() else {
            return Ok(false);
        };
        if !trigger.pending {
            return Ok(false);
        }
        let snapshot = self.triggers.clone();
        if !trigger::clear_pending(&mut self.triggers, id) {
            return Ok(false);
        }
        if let Err(err) = trigger::save(&self.store, &self.triggers) {
            self.triggers = snapshot;
            return Err(err);
        }
        let name = trigger.name;
        match trigger.action {
            Action::TalkToBot { bot_id, text } => {
                let prepared = chat::prepare(&self.store, &bot_id, &text).map_err(|err| format!("触发器「{name}」：{err}"))?;
                if self.panel == Panel::Chat && self.chat_id == bot_id {
                    self.messages = chat::load(&self.store, &bot_id).unwrap_or_default();
                }
                let rx = spawn_work(move |status, confirm| chat::run_with(prepared, http_client::send, status, confirm));
                self.work_status.clear();
                self.job = Some(Job::Chat { bot_id, rx });
                self.set_ok(format!("已触发「{name}」"));
                Ok(true)
            }
            Action::TalkInGroup { group_id, text } => {
                let queue = group::post_user(&self.store, &group_id, &text).map_err(|err| format!("触发器「{name}」：{err}"))?;
                self.reload_group_messages(&group_id);
                self.set_ok(format!("已触发「{name}」"));
                self.continue_group(group_id, queue);
                Ok(self.job.is_some())
            }
        }
    }

    fn save_bot(&mut self) -> Result<(), String> {
        let saved = bots::upsert(&self.store, self.bot_form.clone())?;
        self.bots = bots::list(&self.store)?;
        self.bot_form = saved.clone();
        self.bot_base = saved;
        Ok(())
    }

    fn abandon(&mut self) {
        match self.panel {
            Panel::Provider if self.provider_form.id.is_empty() => self.panel = Panel::Home,
            Panel::Provider => self.provider_form = self.provider_base.clone(),
            Panel::Bot if self.bot_form.id.is_empty() => {
                self.panel = Panel::Home;
                self.messages.clear();
            }
            Panel::Bot => self.bot_form = self.bot_base.clone(),
            Panel::Group => {
                self.group_name = self.group_name_base.clone();
                self.group_folder = self.group_folder_base.clone();
                self.group_terminal = self.group_terminal_base.clone();
            }
            Panel::Mcp if self.mcp_form.id.is_empty() => self.panel = Panel::Home,
            Panel::Mcp => {
                let server = self.mcp_base.clone();
                self.fill_mcp(server);
            }
            Panel::Trigger if self.trigger_form.id.is_empty() => self.panel = Panel::Home,
            Panel::Trigger => self.trigger_form = self.trigger_base.clone(),
            Panel::Home | Panel::Chat => {}
        }
        self.clear_notice();
    }

    fn perform_delete(&mut self, confirm: &Confirm) {
        let deleted = match confirm {
            Confirm::Provider(id) => providers::delete(&self.store, id),
            Confirm::Bot(id) if self.group_speaker_is(id) => Err("这个 Bot 还在回复".into()),
            Confirm::Bot(id) => chat::delete_bot(&self.store, id),
            Confirm::Group(id) if self.group_job(id) => Err("这个群组还在回复".into()),
            Confirm::Group(id) => group::delete(&self.store, id),
            Confirm::Chat(id) if self.chat_job(id) => Err("这个对话还在回复".into()),
            Confirm::Chat(id) => chat::delete_chat(&self.store, id),
            Confirm::Mcp(id) => mcp::delete(&self.store, id),
            Confirm::Trigger(id) => trigger::delete(&self.store, id),
        };
        if deleted.is_ok() {
            if let Confirm::Chat(id) = confirm {
                if self.chat_id == *id {
                    self.messages.clear();
                }
                self.confirm = None;
                self.set_ok("已删除");
                return;
            }
        }
        match deleted {
            Ok(()) => match (
                providers::list(&self.store),
                bots::list(&self.store),
                group::list(&self.store),
                trigger::list(&self.store),
            ) {
                (Ok(providers), Ok(bots), Ok(groups), Ok(triggers)) => {
                    self.providers = providers;
                    self.bots = bots;
                    self.groups = groups;
                    self.triggers = triggers;
                    self.mcp_servers = mcp::load(&self.store).unwrap_or_default();
                    self.panel = Panel::Home;
                    self.chat_id.clear();
                    self.messages.clear();
                    self.clear_group_view();
                    self.confirm = None;
                    self.set_ok("已删除");
                }
                _ => {
                    self.confirm = None;
                    self.set_err("已删除，但重新加载失败");
                }
            },
            Err(err) => {
                self.confirm = None;
                self.set_err(err);
            }
        }
    }

    fn dirty(&self) -> bool {
        match self.panel {
            Panel::Home | Panel::Chat => false,
            Panel::Provider => self.provider_form != self.provider_base,
            Panel::Bot => self.bot_form != self.bot_base,
            Panel::Group => {
                self.group_name != self.group_name_base
                    || self.group_folder != self.group_folder_base
                    || self.group_terminal != self.group_terminal_base
            }
            Panel::Mcp => {
                self.mcp_form != self.mcp_base || self.mcp_args != self.mcp_args_base || self.mcp_env != self.mcp_env_base
            }
            Panel::Trigger => self.trigger_form != self.trigger_base,
        }
    }

    fn busy_for_bot(&self) -> bool {
        matches!(&self.job, Some(Job::Chat { bot_id, .. }) if self.panel == Panel::Chat && bot_id == &self.chat_id)
    }

    fn chat_job(&self, id: &str) -> bool {
        matches!(&self.job, Some(Job::Chat { bot_id, .. }) if bot_id == id)
    }

    fn set_err(&mut self, text: impl Into<String>) {
        self.notice = text.into();
        self.notice_ok = false;
        self.mark_notice();
    }

    fn set_ok(&mut self, text: impl Into<String>) {
        self.notice = text.into();
        self.notice_ok = true;
        self.mark_notice();
    }

    fn clear_notice(&mut self) {
        self.notice.clear();
        self.notice_ok = false;
    }

    fn save_group(&mut self) -> Result<(), String> {
        if self.group_id.is_empty() {
            return Ok(());
        }
        let saved = group::save_settings(&self.store, &self.group_id, &self.group_name, &self.group_folder, &self.group_terminal)?;
        self.groups = group::list(&self.store)?;
        self.group_name = saved.name.clone();
        self.group_name_base = saved.name;
        self.group_folder = saved.folder.clone();
        self.group_folder_base = saved.folder.clone();
        self.group_terminal = saved.terminal.clone();
        self.group_terminal_base = saved.terminal;
        self.reset_browse();
        self.reload_browse(&saved.folder);
        Ok(())
    }

    fn enter_group(&mut self, id: &str) {
        let Some(group) = self.groups.iter().find(|item| item.id == id).cloned() else {
            return;
        };
        self.group_id = group.id.clone();
        self.group_name = group.name.clone();
        self.group_name_base = group.name;
        self.group_folder = group.folder.clone();
        self.group_folder_base = group.folder.clone();
        self.group_terminal = group.terminal.clone();
        self.group_terminal_base = group.terminal.clone();
        self.pending_files.clear();
        self.reset_browse();
        self.reload_browse(&group.folder);
        let mut error = None;
        match group::load(&self.store, &group.id) {
            Ok(messages) => self.group_messages = messages,
            Err(err) => {
                self.group_messages.clear();
                error = Some(err);
            }
        }
        match group::list_files(&self.store, &group.id) {
            Ok(files) => self.group_files = files,
            Err(err) => {
                self.group_files.clear();
                if error.is_none() {
                    error = Some(err);
                }
            }
        }
        self.join_search.clear();
        self.preview_id.clear();
        self.preview_text.clear();
        self.input.clear();
        self.focus_input = true;
        self.panel = Panel::Group;
        self.view = View::Main;
        if let Some(err) = error {
            self.set_err(err);
        }
    }

    fn clear_group_view(&mut self) {
        self.group_id.clear();
        self.group_name.clear();
        self.group_name_base.clear();
        self.group_folder.clear();
        self.group_folder_base.clear();
        self.group_terminal.clear();
        self.group_terminal_base.clear();
        self.reset_browse();
        self.group_messages.clear();
        self.group_files.clear();
        self.join_search.clear();
        self.preview_id.clear();
        self.preview_text.clear();
    }

    fn join_bot_by_id(&mut self, bot_id: &str) {
        if bot_id.is_empty() {
            return;
        }
        match group::add_bot(&self.store, &self.group_id, bot_id) {
            Ok(_) => match group::list(&self.store) {
                Ok(groups) => {
                    self.groups = groups;
                    self.join_search.clear();
                    self.set_ok("已加入");
                }
                Err(err) => self.set_err(err),
            },
            Err(err) => self.set_err(err),
        }
    }

    fn kick_bot(&mut self, bot_id: &str) {
        match group::remove_bot(&self.store, &self.group_id, bot_id) {
            Ok(_) => match group::list(&self.store) {
                Ok(groups) => {
                    self.groups = groups;
                    self.set_ok("已踢出");
                }
                Err(err) => self.set_err(err),
            },
            Err(err) => self.set_err(err),
        }
    }

    fn bot_label(&self, id: &str) -> String {
        self.bots
            .iter()
            .find(|bot| bot.id == id)
            .map(|bot| bot.name.clone())
            .unwrap_or_else(|| "已删除的 Bot".to_string())
    }

    fn group_job(&self, id: &str) -> bool {
        matches!(&self.job, Some(Job::Group { group_id, .. }) if group_id == id)
    }

    fn group_speaker(&self) -> Option<String> {
        match &self.job {
            Some(Job::Group { group_id, bot_id, .. }) if self.panel == Panel::Group && group_id == &self.group_id => {
                Some(bot_id.clone())
            }
            _ => None,
        }
    }

    fn group_speaker_is(&self, id: &str) -> bool {
        matches!(&self.job, Some(Job::Group { bot_id, .. }) if bot_id == id)
    }

    fn import_group_file(&mut self) {
        let Some(path) = rfd::FileDialog::new().set_title("放入群组").pick_file() else {
            return;
        };
        match group::import_path(&self.store, &self.group_id, &path) {
            Ok(file) => {
                if let Err(err) = self.reload_group_files() {
                    self.set_err(err);
                    return;
                }
                self.open_group_file(&file.id);
                if self.notice.is_empty() || self.notice_ok {
                    self.set_ok("已放入文件");
                }
            }
            Err(err) => self.set_err(err),
        }
    }

    fn open_group_file(&mut self, file_id: &str) {
        match group::preview(&self.store, &self.group_id, file_id) {
            Ok(group::Preview::Binary) => {
                self.preview_id = file_id.to_string();
                self.preview_text = "这个文件不是文本，不能在窗口里显示。".into();
                self.view = View::Attach;
            }
            Ok(group::Preview::Text { body, truncated }) => {
                self.preview_id = file_id.to_string();
                self.preview_text = if body.is_empty() {
                    "（空文件）".into()
                } else if truncated {
                    format!("{body}\n\n（只显示前 10 万字）")
                } else {
                    body
                };
                self.view = View::Attach;
            }
            Err(err) => self.set_err(err),
        }
    }

    fn remove_group_file(&mut self, file_id: &str) {
        match group::remove_file(&self.store, &self.group_id, file_id) {
            Ok(()) => {
                if self.preview_id == file_id {
                    self.preview_id.clear();
                    self.preview_text.clear();
                }
                if let Err(err) = self.reload_group_files() {
                    self.set_err(err);
                    return;
                }
                self.set_ok("已移除文件");
            }
            Err(err) => self.set_err(err),
        }
    }

    fn chat_folder(&self) -> Option<String> {
        self.bots
            .iter()
            .find(|item| item.id == self.chat_id)
            .map(|item| item.folder.clone())
            .filter(|folder| !folder.trim().is_empty())
    }

    fn reset_browse(&mut self) {
        self.browse_dir.clear();
        self.browse_entries.clear();
        self.browse_truncated = false;
        self.browse_file.clear();
        self.browse_text.clear();
        self.browse_name.clear();
        self.browse_body.clear();
        self.browse_error.clear();
    }

    fn reload_browse(&mut self, root: &str) {
        if root.trim().is_empty() {
            self.browse_entries.clear();
            self.browse_truncated = false;
            self.browse_error.clear();
            return;
        }
        match folder::list(root, &self.browse_dir) {
            Ok(listing) => {
                self.browse_entries = listing.entries;
                self.browse_truncated = listing.truncated;
                self.browse_error.clear();
            }
            Err(err) => {
                self.browse_entries.clear();
                self.browse_truncated = false;
                self.browse_error = err;
            }
        }
    }

    fn open_browse(&mut self, root: &str, path: &str) {
        match folder::read(root, path) {
            Ok(folder::Preview::Binary) => {
                self.browse_file = path.to_string();
                self.browse_text = "这个文件不是文本，不能在窗口里显示。".into();
                self.view = View::Browse;
            }
            Ok(folder::Preview::Text { body, truncated }) => {
                self.browse_file = path.to_string();
                self.browse_text = if body.is_empty() {
                    "（空文件）".into()
                } else if truncated {
                    format!("{body}\n\n（只显示前 10 万字）")
                } else {
                    body
                };
                self.view = View::Browse;
            }
            Err(err) => self.set_err(err),
        }
    }

    fn write_browse(&mut self, root: &str) {
        let name = self.browse_name.clone();
        let body = self.browse_body.clone();
        match folder::write(root, &self.browse_dir, &name, body.as_bytes()) {
            Ok(path) => {
                self.reload_browse(root);
                self.set_ok("已写入");
                self.open_browse(root, &path);
            }
            Err(err) => self.set_err(err),
        }
    }

    fn import_browse(&mut self, root: &str) {
        let Some(path) = rfd::FileDialog::new().set_title("写入文件夹").pick_file() else {
            return;
        };
        let Some(name) = path.file_name().and_then(|item| item.to_str()) else {
            self.set_err("文件名无效");
            return;
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.set_err(format!("读取文件失败：{err}"));
                return;
            }
        };
        match folder::write(root, &self.browse_dir, name, &bytes) {
            Ok(saved) => {
                self.reload_browse(root);
                self.set_ok("已写入");
                self.open_browse(root, &saved);
            }
            Err(err) => self.set_err(err),
        }
    }

    fn reload_group_files(&mut self) -> Result<(), String> {
        self.group_files = group::list_files(&self.store, &self.group_id)?;
        Ok(())
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_frame(ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(shell::SIDE_BG).to_array()
    }
}

fn join_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

fn parent_rel(dir: &str) -> String {
    match dir.rsplit_once('/') {
        Some((parent, _)) => parent.to_string(),
        None => String::new(),
    }
}

fn folder_field(ui: &mut egui::Ui, text: &mut String, title: &str) {
    setting_label(ui, "文件夹");
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 72.0).max(120.0);
        ui.add(
            egui::TextEdit::singleline(text)
                .desired_width(width)
                .margin(egui::Margin::symmetric(8, 5))
                .hint_text("绝对路径，留空则不浏览"),
        );
        if ui.button("选择").clicked() {
            if let Some(path) = crate::pick_folder::pick(title, text) {
                *text = path.display().to_string();
            }
        }
    });
    note(ui, "点「选择」后，在树里点一下文件夹，再点确定。");
}

fn setting_label(ui: &mut egui::Ui, label: &str) {
    ui.add_space(6.0);
    ui.label(egui::RichText::new(label).color(BRIGHT));
}

fn field(ui: &mut egui::Ui, label: &str, text: &mut String, password: bool, hint: &str) {
    setting_label(ui, label);
    let mut edit = egui::TextEdit::singleline(text)
        .desired_width(f32::INFINITY)
        .margin(egui::Margin::symmetric(8, 5))
        .hint_text(hint);
    if password {
        edit = edit.password(true);
    }
    ui.add(edit);
}

/// 对话记录区：占满编辑区，新消息贴在底部。
fn message_area(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::NONE.inner_margin(egui::Margin { left: 24, right: 24, top: 16, bottom: 8 }).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                add(ui);
            });
        });
}

/// 文件预览标签：上面是路径，下面是等宽正文。
fn show_preview(ui: &mut egui::Ui, title: &str, body: &str) {
    egui::Frame::NONE.inner_margin(egui::Margin { left: 20, right: 20, top: 6, bottom: 6 }).show(ui, |ui| {
        ui.label(egui::RichText::new(title).size(13.0).color(MUTED));
    });
    egui::ScrollArea::both()
        .id_salt(("preview", title))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::NONE.inner_margin(egui::Margin { left: 20, right: 20, top: 0, bottom: 16 }).show(ui, |ui| {
                ui.label(egui::RichText::new(body).monospace().size(14.5).color(TEXT));
            });
        });
}

fn bubble(ui: &mut egui::Ui, caption: Option<&str>, text: &str, mine: bool, extra: impl FnOnce(&mut egui::Ui)) {
    let max_width = (ui.available_width() * 0.75).clamp(200.0, 760.0);
    let layout = if mine {
        egui::Layout::right_to_left(egui::Align::Min)
    } else {
        egui::Layout::left_to_right(egui::Align::Min)
    };
    if let Some(caption) = caption {
        ui.with_layout(layout, |ui| {
            ui.label(egui::RichText::new(caption).size(12.5).color(MUTED));
        });
    }
    ui.with_layout(layout, |ui| {
        let frame = egui::Frame::NONE
            .fill(if mine { USER_BUBBLE } else { CARD })
            .stroke(if mine {
                egui::Stroke::NONE
            } else {
                egui::Stroke::new(1.0_f32, BORDER)
            })
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(12, 8));
        frame.show(ui, |ui| {
            ui.set_max_width(max_width);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(text).size(15.5).color(if mine { BRIGHT } else { TEXT }));
                extra(ui);
            });
        });
    });
    ui.add_space(2.0);
}

fn spawn_work<F>(work: F) -> Receiver<Note>
where
    F: FnOnce(&mut dyn FnMut(&str), &mut dyn FnMut(&str) -> Permit) -> Result<Outcome, String> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let tx_status = tx.clone();
        let tx_ask = tx.clone();
        let mut status = move |text: &str| {
            let _ = tx_status.send(Note::Status(text.to_string()));
        };
        let mut confirm = move |command: &str| ask_permit(&tx_ask, command);
        let result = work(&mut status, &mut confirm);
        let _ = tx.send(Note::Done(result));
    });
    rx
}

fn ask_permit(tx: &Sender<Note>, command: &str) -> Permit {
    let (reply, answer) = mpsc::channel();
    if tx.send(Note::Ask { command: command.to_string(), reply }).is_err() {
        return Permit::Deny;
    }
    match answer.recv_timeout(Duration::from_secs(600)) {
        Ok(true) => Permit::Allow,
        Ok(false) => Permit::Deny,
        Err(_) => Permit::Timeout,
    }
}

fn is_search_provider(provider: &Provider) -> bool {
    crate::search::is_kind(&provider.kind) || providers::task_of(&provider.task).ok() == Some("search")
}

fn terminal_picker(ui: &mut egui::Ui, salt: &str, value: &mut String) {
    setting_label(ui, "终端权限");
    let shown = crate::terminal::label(value);
    egui::ComboBox::from_id_salt(salt)
        .selected_text(shown)
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            ui.selectable_value(value, String::new(), "关闭");
            ui.selectable_value(value, "ask".to_string(), "每次确认");
            ui.selectable_value(value, "allow".to_string(), "直接允许");
        });
}

fn attachment_names(items: &[crate::documents::Attachment]) -> String {
    items.iter().map(|item| item.name.clone()).collect::<Vec<_>>().join("、")
}

fn working_label(task: &str, name: &str) -> String {
    let action = match task {
        "image" => "正在生图…",
        "speech" => "正在生成语音…",
        "video" => "正在生成视频…",
        _ => "正在回复…",
    };
    if name.is_empty() {
        action.to_string()
    } else {
        format!("{name} {action}")
    }
}

fn fit_media(size: egui::Vec2) -> egui::Vec2 {
    if size.x <= 0.0 || size.y <= 0.0 {
        return size;
    }
    let scale = (320.0 / size.x).min(320.0 / size.y).min(1.0);
    egui::vec2(size.x * scale, size.y * scale)
}

fn is_picture(file: &str) -> bool {
    file.ends_with(".png") || file.ends_with(".jpg")
}

fn open_label(file: &str) -> &'static str {
    if is_picture(file) {
        "打开图片"
    } else if file.ends_with(".mp3") || file.ends_with(".wav") {
        "打开语音"
    } else if file.ends_with(".mp4") {
        "打开视频"
    } else {
        "打开文件"
    }
}

fn size_label(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    }
}

fn error_line(ui: &mut egui::Ui, text: &str) {
    egui::Frame::NONE
        .fill(ERROR_BG)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).color(DANGER));
        });
}
