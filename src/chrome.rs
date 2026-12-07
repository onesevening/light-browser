#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Ready, New, Back, Forward, Reload, Go(String), Select(u64), Close(u64),
    Minimize, Maximize, Quit, Drag, FocusAddress, Downloads,
}

pub fn parse(message: &str) -> Option<Command> {
    if message.len() > 8192 { return None; }
    match message {
        "ready" => Some(Command::Ready),
        "new" => Some(Command::New),
        "back" => Some(Command::Back),
        "forward" => Some(Command::Forward),
        "reload" => Some(Command::Reload),
        "downloads" => Some(Command::Downloads),
        "minimize" => Some(Command::Minimize),
        "maximize" => Some(Command::Maximize),
        "quit" => Some(Command::Quit),
        "drag" => Some(Command::Drag),
        "focus" => Some(Command::FocusAddress),
        _ => {
            if let Some(url) = message.strip_prefix("go:") { return Some(Command::Go(url.into())); }
            let (verb, id) = message.split_once(':')?;
            let id = id.parse::<u64>().ok().filter(|id| *id != 0)?;
            match verb {
                "select" => Some(Command::Select(id)),
                "close" => Some(Command::Close(id)),
                _ => None,
            }
        }
    }
}

fn json_string(value: &str) -> String {
    let mut escaped = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            c if c < ' ' => escaped.push_str(&format!("\\u{:04x}", c as u32)),
            c => escaped.push(c),
        }
    }
    escaped.push('"');
    escaped
}

pub struct ChromeState<'a> {
    pub tabs: &'a [(u64, String)], pub active: u64, pub url: &'a str, pub maximized: bool,
    pub can_back: bool, pub can_forward: bool, pub loading: bool, pub downloads_open: bool,
}

pub fn state_json(state: ChromeState<'_>) -> String {
    let ChromeState { tabs, active, url, maximized, can_back, can_forward, loading, downloads_open } = state;
    let tabs = tabs.iter().map(|(id, title)| format!("{{\"id\":{id},\"title\":{}}}",
        json_string(title))).collect::<Vec<_>>().join(",");
    format!("{{\"type\":\"state\",\"tabs\":[{tabs}],\"active\":{active},\"url\":{},\"maximized\":{maximized},\"canBack\":{can_back},\"canForward\":{can_forward},\"loading\":{loading},\"downloadsOpen\":{downloads_open}}}", json_string(url))
}

pub fn downloads_json(items: &[(String, String)]) -> String {
    let items = items.iter().map(|(name, status)| format!("{{\"name\":{},\"status\":{}}}",
        json_string(name), json_string(status))).collect::<Vec<_>>().join(",");
    format!("{{\"type\":\"downloads\",\"items\":[{items}]}}")
}

#[cfg(test)]
mod tests {
    use super::{downloads_json, parse, state_json, ChromeState, Command};

    #[test]
    fn commands_reject_unrecognized_and_invalid_tab_ids() {
        assert_eq!(parse("select:12"), Some(Command::Select(12)));
        assert_eq!(parse("downloads"), Some(Command::Downloads));
        assert_eq!(parse("close:3"), Some(Command::Close(3)));
        assert_eq!(parse("close:bad"), None);
        assert_eq!(parse("select:0"), None);
        assert_eq!(parse("go:https://example.com"), Some(Command::Go("https://example.com".into())));
        assert_eq!(parse("unknown"), None);
    }

    #[test]
    fn snapshot_escapes_web_content_without_changing_command_structure() {
        let json = state_json(ChromeState { tabs: &[(1, "Hello \"World\"\n<script>".into())], active: 1,
            url: "https://example.com/a?x=\"&y=\\", maximized: true, can_back: false, can_forward: true,
            loading: true, downloads_open: false });
        assert!(json.contains("\"canBack\":false,\"canForward\":true,\"loading\":true,\"downloadsOpen\":false"));
        assert!(downloads_json(&[("A\"B".into(), "Complete".into())]).contains("\"name\":\"A\\\"B\""));
        assert!(json.contains("\"title\":\"Hello \\\"World\\\"\\n<script>\""));
        assert!(json.contains("\"url\":\"https://example.com/a?x=\\\"&y=\\\\\""));
        assert!(json.contains("\"active\":1"));
        assert!(json.contains("\"maximized\":true"));
        assert!(!json.contains("World\"\n"));
    }
}
