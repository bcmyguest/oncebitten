//! Which of oncebitten's Codex hooks Codex skips. Codex runs a hook only while
//! `config.toml` holds the hash of what the user trusted.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::hooks;
use crate::proof;

/// What Codex assumes for a hook without a `timeout`, in seconds.
const DEFAULT_TIMEOUT: u64 = 600;
/// Events whose matcher Codex drops before it hashes the hook.
const WITHOUT_MATCHER: [&str; 2] = ["user_prompt_submit", "stop"];
/// How a person trusts them.
pub const FIX: &str =
    "start codex and trust the oncebitten hooks when it asks, or open /hooks there";

/// Why Codex skips a hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Skipped {
    /// Nobody trusted it.
    New,
    /// It is not what the user trusted.
    Changed,
    /// The user turned it off.
    Off,
}

impl Skipped {
    pub fn why(self) -> &'static str {
        match self {
            Skipped::New => "not trusted yet",
            Skipped::Changed => "changed since you trusted it",
            Skipped::Off => "turned off in Codex",
        }
    }
}

/// The hook as Codex hashes it: compact JSON with sorted keys, so the fields stay in this order.
#[derive(Serialize)]
struct Identity<'a> {
    event_name: &'a str,
    hooks: [Handler<'a>; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    matcher: Option<&'a str>,
}

#[derive(Serialize)]
struct Handler<'a> {
    r#async: bool,
    command: &'a str,
    #[serde(rename = "statusMessage", skip_serializing_if = "Option::is_none")]
    status_message: Option<&'a str>,
    timeout: u64,
    r#type: &'static str,
}

/// oncebitten's hooks in the Codex hooks file `hooks_file` that Codex skips, by
/// event, judged by the `hooks.state` table of `config`.
pub fn skipped(config: &Path, hooks_file: &Path) -> Vec<(String, Skipped)> {
    let Some(file) = fs::read_to_string(hooks_file)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return Vec::new();
    };
    let states = states(config);
    let mut found = Vec::new();
    for (event, groups) in file["hooks"].as_object().into_iter().flatten() {
        let name = snake_case(event);
        for (at, group) in groups.as_array().into_iter().flatten().enumerate() {
            let entries = group["hooks"].as_array().into_iter().flatten();
            for (index, hook) in entries.enumerate().filter(|(_, hook)| hooks::is_any(hook)) {
                let key = format!("{}:{name}:{at}:{index}", hooks_file.display());
                let state = states.get(&key);
                let trusted = state.and_then(|state| state.get("trusted_hash")?.as_str());
                let off = state.and_then(|state| state.get("enabled")?.as_bool()) == Some(false);
                let why = match trusted {
                    _ if off => Skipped::Off,
                    None => Skipped::New,
                    Some(hash) if hash != current_hash(&name, group, hook) => Skipped::Changed,
                    Some(_) => continue,
                };
                found.push((event.clone(), why));
            }
        }
    }
    found
}

/// Whether the user trusted any hook of the plugin whose id starts with `prefix`.
pub fn plugin_trusted(config: &Path, prefix: &str) -> bool {
    states(config)
        .iter()
        .any(|(key, state)| key.starts_with(prefix) && state.get("trusted_hash").is_some())
}

/// "PreToolUse, Stop (not trusted yet); UserPromptSubmit (changed since you trusted it)".
pub fn describe(skipped: &[(String, Skipped)]) -> String {
    let mut by_reason: BTreeMap<Skipped, Vec<&str>> = BTreeMap::new();
    for (event, why) in skipped {
        let events = by_reason.entry(*why).or_default();
        if !events.contains(&event.as_str()) {
            events.push(event);
        }
    }
    let parts: Vec<String> = by_reason
        .iter()
        .map(|(why, events)| format!("{} ({})", events.join(", "), why.why()))
        .collect();
    parts.join("; ")
}

/// The hash Codex keeps for `hook` of `group` once the user trusts it.
pub fn current_hash(event: &str, group: &Value, hook: &Value) -> String {
    let identity = Identity {
        event_name: event,
        hooks: [Handler {
            r#async: hook["async"].as_bool().unwrap_or(false),
            command: hook["command"].as_str().unwrap_or_default(),
            status_message: hook["statusMessage"].as_str(),
            timeout: hook["timeout"].as_u64().unwrap_or(DEFAULT_TIMEOUT),
            r#type: "command",
        }],
        matcher: group["matcher"]
            .as_str()
            .filter(|_| !WITHOUT_MATCHER.contains(&event)),
    };
    let text = serde_json::to_string(&identity).unwrap_or_default();
    format!("sha256:{}", proof::exact_sha256(&text))
}

/// The `hooks.state` table of a Codex `config.toml`; empty when it cannot be read.
fn states(config: &Path) -> BTreeMap<String, toml::Value> {
    fs::read_to_string(config)
        .ok()
        .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
        .and_then(|table| table.get("hooks")?.get("state")?.as_table().cloned())
        .into_iter()
        .flatten()
        .collect()
}

/// `PreToolUse` as `pre_tool_use`.
fn snake_case(event: &str) -> String {
    let mut out = String::new();
    for (index, letter) in event.char_indices() {
        if letter.is_ascii_uppercase() && index > 0 {
            out.push('_');
        }
        out.push(letter.to_ascii_lowercase());
    }
    out
}
