// Helm plugin: Microsoft Teams. Other plugins open Teams meeting links here with the command "teams.join".
#![windows_subsystem = "windows"]

use helm_web::{
    WebAdapter, host, js_str, open, open_url, run_script, running,
    sdk::{CommandInvoke, EventParams, InstanceInfo, Map, NOT_AVAILABLE, Reply, RpcError, Schedule, Value},
};

const JOIN: &str = "teams.join";

struct Teams;

// Whether Teams is held Available now: never once clocked out today, always while clocked in, otherwise
// on schedule days from `start` to `end` o'clock.
fn avail_now(s: &Schedule, weekday: u16, hour: u32, start: u32, end: u32) -> bool {
    if s.clocked_out {
        return false;
    }
    if s.clocked_in {
        return true;
    }
    s.days >> weekday & 1 == 1 && (start..end).contains(&hour)
}

fn opt_bool(cfg: &Map<String, Value>, key: &str, default: bool) -> bool {
    cfg.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn opt_u32(cfg: &Map<String, Value>, key: &str, default: u32) -> u32 {
    cfg.get(key).and_then(Value::as_u64).map(|v| v as u32).unwrap_or(default)
}

fn publish_schema() {
    use helm_web::sdk::{Field, FieldKind, Section, SettingsSchema, json};
    let f = |key: &str, label: &str, help: &str, default: Value, kind: FieldKind| Field {
        key: key.into(),
        label: label.into(),
        help: help.into(),
        default,
        kind,
    };
    let schema = SettingsSchema {
        sections: vec![Section {
            title: "Teams".into(),
            fields: vec![
                f("activity", "Count the Activity badge", "Count Activity (mentions, reactions, replies) as well as Chat.", json!(true), FieldKind::Toggle),
                f("threads", "List followed threads", "While hidden, the page rests on Followed threads so their unread replies are listed.", json!(true), FieldKind::Toggle),
                f(
                    "available",
                    "Hold the Available status",
                    "No idle detection on the schedule days between these hours (always while clocked in).",
                    json!(true),
                    FieldKind::Toggle,
                ),
                f(
                    "avail_start",
                    "Hold Available from / to",
                    "",
                    json!(6),
                    FieldKind::HourRange { end_key: "avail_end".into(), end_default: json!(15) },
                ),
            ],
        }],
        instance_fields: vec![
            f("url", "Address", "", json!("https://teams.cloud.microsoft/"), FieldKind::Url { placeholder: String::new() }),
            f(
                "profile",
                "Browser profile",
                "Instances that share a profile share their logins.",
                json!("main"),
                FieldKind::Text { placeholder: String::new() },
            ),
            helm_web::mic_field(),
        ],
    };
    host().settings_schema(schema);
}

impl WebAdapter for Teams {
    fn started(&self, _: &InstanceInfo) {
        publish_schema();
    }
    fn config_changed(&self) {
        publish_schema();
    }
    fn script(&self, inst: &InstanceInfo) -> String {
        let mic = inst.settings.get("mic").and_then(Value::as_str).unwrap_or("");
        format!("window.__opts.mic = {};\n{}", Value::from(mic), include_str!("../adapters/teams.js"))
    }
    fn opts(&self) -> Map<String, Value> {
        let h = host();
        let cfg = h.config();
        let sched = h.schedule();
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let now = avail_now(&sched, t.wDayOfWeek, t.wHour as u32, opt_u32(&cfg, "avail_start", 6), opt_u32(&cfg, "avail_end", 15));
        Map::from_iter([
            ("activity".to_string(), opt_bool(&cfg, "activity", true).into()),
            ("threads".to_string(), opt_bool(&cfg, "threads", true).into()),
            ("avail".to_string(), (opt_bool(&cfg, "available", true) || sched.clocked_in).into()),
            ("availNow".to_string(), now.into()),
        ])
    }
    fn icon_url(&self) -> Option<&'static str> {
        Some("https://teams.public.onecdn.static.microsoft/evergreen-assets/icons/microsoft_teams_logo_refresh_v2025.ico")
    }
    fn panel_selector(&self) -> &'static str {
        r#"[data-tid="app-layout-area--main"]"#
    }
    // Chats and threads open inside the running page (clicking their row) rather than by address.
    fn open_url(&self, id: &str, url: &str) -> bool {
        if !url.starts_with("teams-chat:") && !url.starts_with("teams-thread:") {
            return false;
        }
        run_script(id, &format!("window.__openChat && window.__openChat('{}')", js_str(url)));
        open(id);
        true
    }
    fn panel_url(&self, _: &str, url: &str) -> Option<String> {
        match url.strip_prefix("teams-chat:") {
            Some(conv) if !conv.starts_with("slice-") => Some(format!("https://teams.cloud.microsoft/l/chat/{conv}/conversations")),
            Some(_) => None,
            None if url.starts_with("teams-thread:") => None,
            None => Some(url.to_string()),
        }
    }
    fn subscriptions(&self) -> Vec<String> {
        vec!["host.clock_in".into(), "host.clock_out".into()]
    }
    fn commands(&self) -> Vec<String> {
        vec![JOIN.into()]
    }
    fn event(&self, e: EventParams) {
        let script = match e.topic.as_str() {
            // Clocking in holds Available again today.
            "host.clock_in" => "localStorage.removeItem('__availDay');",
            // Clocking out resets the status before the group closes.
            "host.clock_out" => "window.__clockOut && window.__clockOut();",
            _ => return,
        };
        for id in running() {
            run_script(&id, script);
        }
    }
    fn command(&self, c: CommandInvoke, reply: Reply) {
        if c.command != JOIN {
            reply.err(RpcError::new(helm_web::sdk::METHOD_NOT_FOUND, format!("unknown command {}", c.command)));
            return;
        }
        let Some(url) = c.args.as_str().filter(|u| u.starts_with("https://")) else {
            reply.err(RpcError::new(helm_web::sdk::INVALID_PARAMS, "expected a meeting url"));
            return;
        };
        match running().into_iter().next() {
            Some(id) => {
                open_url(&id, url);
                reply.ok(true);
            }
            None => reply.err(RpcError::new(NOT_AVAILABLE, "Teams isn't running")),
        }
    }
}

fn main() {
    helm_web::run(Teams)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_window() {
        let s = Schedule { days: 0b0111110, ..Default::default() };
        assert!(avail_now(&s, 1, 8, 6, 15));
        assert!(!avail_now(&s, 1, 15, 6, 15));
        assert!(!avail_now(&s, 0, 8, 6, 15));
        assert!(avail_now(&Schedule { clocked_in: true, ..s.clone() }, 0, 22, 6, 15));
        assert!(!avail_now(&Schedule { clocked_out: true, clocked_in: true, ..s }, 1, 8, 6, 15));
    }

    #[test]
    fn panel_urls() {
        let t = Teams;
        assert_eq!(t.panel_url("teams", "teams-chat:19:abc").as_deref(), Some("https://teams.cloud.microsoft/l/chat/19:abc/conversations"));
        assert_eq!(t.panel_url("teams", "teams-chat:slice-1"), None);
        assert_eq!(t.panel_url("teams", "teams-thread:1"), None);
    }
}
