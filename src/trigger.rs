//! 到点以后代替用户说一句话。
//!
//! 事件和行为都是枚举。加一种事件时，要补 `Event`、`event_kind`、`blank_event`、`is_due`、`arm_fresh`、`wake_after`。
//! 加一种行为时，要补 `Action`、`action_kind`、`blank_action`，以及界面里执行这一支的匹配。

use serde::{Deserialize, Serialize};

use crate::bots;
use crate::group;
use crate::store::{self, Store};

const FILE: &str = "triggers.json";

/// 倒计时最长 7 天。
pub const MAX_SECONDS: u64 = 7 * 24 * 60 * 60;
const MAX_TEXT: usize = 100_000;

const EVENTS: &[(&str, &str)] = &[("localTime", "本地时间"), ("countdown", "倒计时")];
const ACTIONS: &[(&str, &str)] = &[("talkToBot", "向某个 Bot 说话"), ("talkInGroup", "在某个群聊里说话")];

/// 用来判断到点的时刻。`unix` 是 UTC 秒，年月日时分是本地时间。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub unix: i64,
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

impl Moment {
    pub fn date_key(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Event {
    #[serde(rename = "localTime")]
    LocalTime { hour: u8, minute: u8 },
    #[serde(rename = "countdown")]
    Countdown { seconds: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Action {
    #[serde(rename = "talkToBot")]
    TalkToBot {
        #[serde(rename = "botId")]
        bot_id: String,
        text: String,
    },
    #[serde(rename = "talkInGroup")]
    TalkInGroup {
        #[serde(rename = "groupId")]
        group_id: String,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trigger {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    pub event: Event,
    pub action: Action,
    /// 倒计时的起点，unix 秒。没武装时是 0。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub armed_at: i64,
    /// 本地时间上次触发的日期，形如 2026-11-02。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fired_on: String,
    /// 倒计时已经触发过。
    #[serde(default, skip_serializing_if = "is_false")]
    pub fired: bool,
    /// 已经到点，还没把这句话送出去。
    #[serde(default, skip_serializing_if = "is_false")]
    pub pending: bool,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Action {
    pub fn text(&self) -> &str {
        match self {
            Action::TalkToBot { text, .. } => text,
            Action::TalkInGroup { text, .. } => text,
        }
    }

    pub fn text_mut(&mut self) -> &mut String {
        match self {
            Action::TalkToBot { text, .. } => text,
            Action::TalkInGroup { text, .. } => text,
        }
    }

    pub fn target(&self) -> &str {
        match self {
            Action::TalkToBot { bot_id, .. } => bot_id,
            Action::TalkInGroup { group_id, .. } => group_id,
        }
    }

    pub fn set_target(&mut self, id: String) {
        match self {
            Action::TalkToBot { bot_id, .. } => *bot_id = id,
            Action::TalkInGroup { group_id, .. } => *group_id = id,
        }
    }
}

pub fn draft() -> Trigger {
    Trigger {
        id: String::new(),
        name: String::new(),
        enabled: true,
        event: Event::LocalTime { hour: 9, minute: 0 },
        action: Action::TalkToBot { bot_id: String::new(), text: String::new() },
        armed_at: 0,
        fired_on: String::new(),
        fired: false,
        pending: false,
    }
}

pub fn event_kinds() -> &'static [(&'static str, &'static str)] {
    EVENTS
}

pub fn action_kinds() -> &'static [(&'static str, &'static str)] {
    ACTIONS
}

pub fn event_kind(event: &Event) -> &'static str {
    match event {
        Event::LocalTime { .. } => "localTime",
        Event::Countdown { .. } => "countdown",
    }
}

pub fn action_kind(action: &Action) -> &'static str {
    match action {
        Action::TalkToBot { .. } => "talkToBot",
        Action::TalkInGroup { .. } => "talkInGroup",
    }
}

pub fn event_label(kind: &str) -> &'static str {
    EVENTS.iter().find(|(id, _)| *id == kind).map(|(_, label)| *label).unwrap_or("未知")
}

pub fn action_label(kind: &str) -> &'static str {
    ACTIONS.iter().find(|(id, _)| *id == kind).map(|(_, label)| *label).unwrap_or("未知")
}

pub fn blank_event(kind: &str) -> Option<Event> {
    match kind {
        "localTime" => Some(Event::LocalTime { hour: 9, minute: 0 }),
        "countdown" => Some(Event::Countdown { seconds: 60 }),
        _ => None,
    }
}

pub fn blank_action(kind: &str) -> Option<Action> {
    match kind {
        "talkToBot" => Some(Action::TalkToBot { bot_id: String::new(), text: String::new() }),
        "talkInGroup" => Some(Action::TalkInGroup { group_id: String::new(), text: String::new() }),
        _ => None,
    }
}

/// 换成另一种事件。种类不变时保留原来的时分或秒数。未知种类返回 false。
pub fn set_event_kind(event: &mut Event, kind: &str) -> bool {
    if event_kind(event) == kind {
        return true;
    }
    match blank_event(kind) {
        Some(next) => {
            *event = next;
            true
        }
        None => false,
    }
}

/// 换成另一种行为。会留下已经写好的话，并清空原来的对象。未知种类返回 false。
pub fn set_action_kind(action: &mut Action, kind: &str) -> bool {
    if action_kind(action) == kind {
        return true;
    }
    let text = action.text().to_string();
    let Some(mut next) = blank_action(kind) else {
        return false;
    };
    *next.text_mut() = text;
    *action = next;
    true
}

pub fn list(store: &Store) -> Result<Vec<Trigger>, String> {
    store.load_vec(FILE)
}

pub fn save(store: &Store, items: &[Trigger]) -> Result<(), String> {
    store.save_vec(FILE, items)
}

pub fn upsert(store: &Store, mut trigger: Trigger, baseline: Option<&Trigger>, now: Moment) -> Result<Trigger, String> {
    trigger = validate(store, trigger)?;
    if trigger.id.is_empty() {
        trigger.id = store::new_id();
    } else if !store::is_safe_id(&trigger.id) {
        return Err("非法触发器编号".into());
    }
    let mut all = list(store)?;
    let disk = all.iter().find(|item| item.id == trigger.id).cloned();
    let baseline = baseline.filter(|item| item.id == trigger.id);
    apply_save(&mut trigger, disk.as_ref(), baseline, now);
    if let Some(pos) = all.iter().position(|item| item.id == trigger.id) {
        all[pos] = trigger.clone();
    } else {
        all.push(trigger.clone());
    }
    save(store, &all)?;
    Ok(trigger)
}

pub fn delete(store: &Store, id: &str) -> Result<(), String> {
    if !store::is_safe_id(id) {
        return Err("非法触发器编号".into());
    }
    let mut all = list(store)?;
    let before = all.len();
    all.retain(|item| item.id != id);
    if all.len() == before {
        return Err("触发器不存在".into());
    }
    save(store, &all)
}

/// 这一分钟或这一次倒计时是否到了。已经挂起等待开口的不再算。
pub fn is_due(trigger: &Trigger, now: Moment) -> bool {
    if !trigger.enabled || trigger.pending {
        return false;
    }
    match &trigger.event {
        Event::LocalTime { hour, minute } => {
            *hour <= 23 && *minute <= 59 && now.hour == *hour && now.minute == *minute && trigger.fired_on != now.date_key()
        }
        Event::Countdown { seconds } => {
            *seconds >= 1 && trigger.armed_at > 0 && !trigger.fired && now.unix >= trigger.armed_at.saturating_add(*seconds as i64)
        }
    }
}

/// 把到点的触发器标成待开口。倒计时标完就关闭。返回有没有改动。
pub fn tick(triggers: &mut [Trigger], now: Moment) -> bool {
    let mut changed = false;
    for trigger in triggers {
        if needs_arm(trigger) {
            trigger.armed_at = now.unix.max(1);
            changed = true;
        }
        if is_due(trigger, now) {
            settle(trigger, now);
            changed = true;
        }
    }
    changed
}

pub fn pending_ids(triggers: &[Trigger]) -> Vec<String> {
    triggers.iter().filter(|item| item.pending).map(|item| item.id.clone()).collect()
}

/// 这句话已经送出，或这次开口失败。没找到、或本来就没挂起时返回 false。
pub fn clear_pending(triggers: &mut [Trigger], id: &str) -> bool {
    let Some(trigger) = triggers.iter_mut().find(|item| item.id == id) else {
        return false;
    };
    if !trigger.pending {
        return false;
    }
    trigger.pending = false;
    true
}

pub fn countdown_left(trigger: &Trigger, now: Moment) -> Option<u64> {
    let Event::Countdown { seconds } = &trigger.event else {
        return None;
    };
    if !trigger.enabled || trigger.fired || trigger.armed_at <= 0 {
        return None;
    }
    let due = trigger.armed_at.saturating_add(*seconds as i64);
    Some(due.saturating_sub(now.unix).max(0) as u64)
}

pub fn summary(trigger: &Trigger, now: Moment) -> String {
    if trigger.pending {
        return "即将说话".to_string();
    }
    if !trigger.enabled {
        return "已关闭".to_string();
    }
    match &trigger.event {
        Event::LocalTime { hour, minute } => format!("每天 {hour:02}:{minute:02}"),
        Event::Countdown { seconds } => match countdown_left(trigger, now) {
            Some(left) => format!("还剩 {left} 秒"),
            None => format!("{seconds} 秒后"),
        },
    }
}

/// 有倒计时或待开口时 1 秒看一次，只有本地时间时 15 秒看一次。
pub fn wake_after(triggers: &[Trigger]) -> Option<u64> {
    let mut soon = false;
    let mut daily = false;
    for trigger in triggers {
        if trigger.pending {
            soon = true;
        }
        if trigger.enabled {
            match &trigger.event {
                Event::Countdown { .. } => soon = true,
                Event::LocalTime { .. } => daily = true,
            }
        }
    }
    if soon {
        Some(1)
    } else if daily {
        Some(15)
    } else {
        None
    }
}

pub fn local_now() -> Moment {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|item| item.as_secs() as i64)
        .unwrap_or(0);
    let (year, month, day, hour, minute) = local_parts();
    Moment { unix, year, month, day, hour, minute }
}

fn needs_arm(trigger: &Trigger) -> bool {
    trigger.enabled && !trigger.fired && !trigger.pending && trigger.armed_at == 0 && matches!(trigger.event, Event::Countdown { .. })
}

fn settle(trigger: &mut Trigger, now: Moment) {
    trigger.pending = true;
    match &trigger.event {
        Event::LocalTime { .. } => trigger.fired_on = now.date_key(),
        Event::Countdown { .. } => {
            trigger.fired = true;
            trigger.enabled = false;
        }
    }
}

fn apply_save(trigger: &mut Trigger, disk: Option<&Trigger>, baseline: Option<&Trigger>, now: Moment) {
    let Some(disk) = disk else {
        arm_fresh(trigger, now);
        return;
    };
    let changed = match baseline {
        Some(old) => old.event != trigger.event || old.enabled != trigger.enabled,
        None => disk.event != trigger.event || disk.enabled != trigger.enabled,
    };
    if changed {
        arm_fresh(trigger, now);
        return;
    }
    trigger.armed_at = disk.armed_at;
    trigger.fired_on = disk.fired_on.clone();
    trigger.fired = disk.fired;
    trigger.pending = disk.pending;
    if disk.fired && matches!(trigger.event, Event::Countdown { .. }) {
        trigger.enabled = false;
    }
}

fn arm_fresh(trigger: &mut Trigger, now: Moment) {
    trigger.pending = false;
    trigger.fired = false;
    trigger.fired_on.clear();
    match &trigger.event {
        Event::LocalTime { .. } => trigger.armed_at = 0,
        Event::Countdown { .. } => {
            trigger.armed_at = if trigger.enabled { now.unix.max(1) } else { 0 };
        }
    }
}

fn validate(store: &Store, mut trigger: Trigger) -> Result<Trigger, String> {
    trigger.name = trigger.name.trim().to_string();
    if trigger.name.is_empty() {
        return Err("请填写触发器名字".into());
    }
    if trigger.name.chars().count() > 80 {
        return Err("触发器名字过长".into());
    }
    if !trigger.id.is_empty() && !store::is_safe_id(&trigger.id) {
        return Err("非法触发器编号".into());
    }
    match &trigger.event {
        Event::LocalTime { hour, minute } => {
            if *hour > 23 || *minute > 59 {
                return Err("请填写有效的本地时间".into());
            }
        }
        Event::Countdown { seconds } => {
            if *seconds < 1 || *seconds > MAX_SECONDS {
                return Err(format!("倒计时要在 1 到 {MAX_SECONDS} 秒之间"));
            }
        }
    }
    let text = trigger.action.text().trim().to_string();
    if text.is_empty() {
        return Err("请填写要说的话".into());
    }
    if text.chars().count() > MAX_TEXT {
        return Err("要说的话太长".into());
    }
    *trigger.action.text_mut() = text;
    match &trigger.action {
        Action::TalkToBot { bot_id, .. } => {
            if bot_id.is_empty() || !store::is_safe_id(bot_id) {
                return Err("请选择 Bot".into());
            }
            bots::get(store, bot_id).map_err(|_| "Bot 不存在".to_string())?;
        }
        Action::TalkInGroup { group_id, .. } => {
            if group_id.is_empty() || !store::is_safe_id(group_id) {
                return Err("请选择群组".into());
            }
            group::get(store, group_id).map_err(|_| "群组不存在".to_string())?;
        }
    }
    Ok(trigger)
}

#[cfg(windows)]
fn local_parts() -> (i32, u8, u8, u8, u8) {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    extern "system" {
        fn GetLocalTime(time: *mut SystemTime);
    }
    let mut time = SystemTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut time) };
    (time.year as i32, time.month as u8, time.day as u8, time.hour as u8, time.minute as u8)
}

#[cfg(not(windows))]
fn local_parts() -> (i32, u8, u8, u8, u8) {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|item| item.as_secs() as i64)
        .unwrap_or(0);
    let days = unix.div_euclid(86_400);
    let tod = unix.rem_euclid(86_400) as u32;
    let hour = (tod / 3600) as u8;
    let minute = ((tod % 3600) / 60) as u8;
    let (year, month, day) = civil_from_days(days);
    (year, month, day, hour, minute)
}

#[cfg(not(windows))]
fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
    let year = (y + if month <= 2 { 1 } else { 0 }) as i32;
    (year, month, day)
}
