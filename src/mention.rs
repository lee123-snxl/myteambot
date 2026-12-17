//! 群组消息里的 @ 点名。

pub const EVERYONE: &str = "所有人";

/// 输入框里正在输入的点名。`at` 和 `end` 都是字符下标，含 `@`、不含 `end`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picker {
    pub at: usize,
    pub end: usize,
    pub names: Vec<String>,
}

/// 这一轮要回复的成员，按 `members` 的顺序。
/// 点到具体的人就只留他们；点了「所有人」，或没有点到成员，就留下全部。
pub fn reply_ids(text: &str, members: &[(String, String)]) -> Vec<String> {
    let (everyone, picked) = mentioned(text, members);
    if everyone || picked.is_empty() {
        return members.iter().map(|(id, _)| id.clone()).collect();
    }
    members
        .iter()
        .filter(|(id, _)| picked.contains(id))
        .map(|(id, _)| id.clone())
        .collect()
}

/// Bot 回复中被明确 @ 到的成员。没有点名时返回空，不应用用户消息的“全员默认回复”规则。
pub fn mentioned_ids(text: &str, members: &[(String, String)]) -> Vec<String> {
    let (everyone, picked) = mentioned(text, members);
    if everyone {
        return members.iter().map(|(id, _)| id.clone()).collect();
    }
    members
        .iter()
        .filter(|(id, _)| picked.contains(id))
        .map(|(id, _)| id.clone())
        .collect()
}

fn mentioned(text: &str, members: &[(String, String)]) -> (bool, Vec<String>) {
    let chars: Vec<char> = text.chars().collect();
    let mut everyone = false;
    let mut picked = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if !is_mark(chars[index]) || !mark_boundary(&chars, index) {
            index += 1;
            continue;
        }
        let rest: String = chars[index + 1..].iter().collect();
        let Some(hit) = longest(&rest, members) else {
            index += 1;
            continue;
        };
        if hit.everyone {
            everyone = true;
        } else {
            for id in hit.ids {
                if !picked.contains(&id) {
                    picked.push(id);
                }
            }
        }
        index += 1 + hit.chars;
    }
    (everyone, picked)
}

/// 光标停在未写完的点名上时，列出可点的名字。「所有人」在最前，同名只出现一次。
pub fn picker(text: &str, cursor: usize, names: &[String]) -> Option<Picker> {
    let chars: Vec<char> = text.chars().collect();
    if cursor == 0 || cursor > chars.len() {
        return None;
    }
    let mut index = cursor;
    while index > 0 {
        let ch = chars[index - 1];
        if is_mark(ch) {
            let at = index - 1;
            if !mark_boundary(&chars, at) {
                return None;
            }
            let filter: String = chars[index..cursor].iter().collect();
            if filter.chars().any(char::is_whitespace) {
                return None;
            }
            let mut shown = Vec::new();
            if EVERYONE.starts_with(&filter) {
                shown.push(EVERYONE.to_string());
            }
            for name in names {
                if name.is_empty() || name == EVERYONE || !name.starts_with(&filter) {
                    continue;
                }
                if !shown.contains(name) {
                    shown.push(name.clone());
                }
            }
            if shown.is_empty() {
                return None;
            }
            return Some(Picker { at, end: cursor, names: shown });
        }
        if ch.is_whitespace() {
            return None;
        }
        index -= 1;
    }
    None
}

/// 用「@名字」换掉 `at..end`。后面已有空白就不再加空格。返回新文本和光标字符下标。
pub fn apply(text: &str, at: usize, end: usize, name: &str) -> (String, usize) {
    let chars: Vec<char> = text.chars().collect();
    let at = at.min(chars.len());
    let end = end.clamp(at, chars.len());
    let spacer = match chars.get(end) {
        Some(ch) if ch.is_whitespace() => false,
        _ => true,
    };
    let mut out = String::new();
    out.extend(chars[..at].iter());
    out.push('@');
    out.push_str(name);
    if spacer {
        out.push(' ');
    }
    out.extend(chars[end..].iter());
    let cursor = at + 1 + name.chars().count() + usize::from(spacer);
    (out, cursor)
}

struct Hit {
    chars: usize,
    everyone: bool,
    ids: Vec<String>,
}

fn longest(rest: &str, members: &[(String, String)]) -> Option<Hit> {
    let everyone_len = prefix_chars(rest, EVERYONE);
    let mut best = everyone_len;
    let mut ids = Vec::new();
    for (id, name) in members {
        let len = prefix_chars(rest, name);
        if len == 0 || len < best {
            continue;
        }
        if len > best {
            best = len;
            ids.clear();
        }
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    if best == 0 {
        return None;
    }
    if best == everyone_len {
        return Some(Hit { chars: best, everyone: true, ids: Vec::new() });
    }
    Some(Hit { chars: best, everyone: false, ids })
}

fn prefix_chars(text: &str, name: &str) -> usize {
    if name.is_empty() || !text.starts_with(name) {
        return 0;
    }
    name.chars().count()
}

fn is_mark(ch: char) -> bool {
    ch == '@' || ch == '＠'
}

fn mark_boundary(chars: &[char], index: usize) -> bool {
    index == 0 || !chars[index - 1].is_ascii_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::{mentioned_ids, reply_ids};

    fn members() -> Vec<(String, String)> {
        vec![("a".into(), "研究员".into()), ("b".into(), "产品经理".into()), ("c".into(), "技术评估".into())]
    }

    #[test]
    fn bot_mentions_only_explicit_recipients() {
        assert_eq!(mentioned_ids("我同意。@技术评估 请核对这个依赖。", &members()), vec!["c"]);
        assert!(mentioned_ids("我同意产品经理的观点。", &members()).is_empty());
    }

    #[test]
    fn bot_can_invite_everyone_and_ignore_email_style_at() {
        assert_eq!(mentioned_ids("@所有人 请补充。", &members()), vec!["a", "b", "c"]);
        assert!(mentioned_ids("a@example.com", &members()).is_empty());
    }

    #[test]
    fn user_mentions_keep_default_all_behavior() {
        assert_eq!(reply_ids("请讨论这个问题", &members()), vec!["a", "b", "c"]);
        assert_eq!(reply_ids("@产品经理 请评估", &members()), vec!["b"]);
    }
}
