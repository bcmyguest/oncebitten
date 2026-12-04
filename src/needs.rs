//! A rule's `[needs]`: the model backends and network hosts it requires, and whether this machine meets them.

use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::config::Judge;
use crate::engine::native::find_on_path;
use crate::registry::{Layer, Resolved};
use crate::rule::Needs;

/// `claude -p`, the Claude Code CLI.
pub const CLAUDE_P: &str = "claude-p";
/// hs-decide-1-flash behind `judge.decide_url`.
pub const HS_DECIDE: &str = "hs-decide";
/// The names `[needs].model` takes.
pub const MODELS: &[&str] = &[CLAUDE_P, HS_DECIDE];
const CLAUDE_PROGRAM: &str = "claude";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// [`unmet_with`] under the default `[judge]` settings.
pub fn unmet(resolved: &Resolved) -> Vec<String> {
    unmet_with(resolved, &Judge::default())
}

/// Each unmet need, in words. Empty when every need is met. A network need of
/// a rule from a synced source stays unmet unchecked, so third-party rules
/// cannot make oncebitten connect to hosts they name.
pub fn unmet_with(resolved: &Resolved, judge: &Judge) -> Vec<String> {
    let needs = &resolved.rule.needs;
    let mut missing = Vec::new();
    if let Some(model) = &needs.model {
        missing.extend(model_unmet(model, judge));
    }
    for host in &needs.network {
        if let Layer::Source(source) = &resolved.layer {
            missing.push(format!(
                "network {host}: not checked for a rule from source `{source}`; only project and local rules may name hosts"
            ));
        } else if !reachable(host) {
            missing.push(format!("network {host}: not reachable"));
        }
    }
    missing
}

/// Why the backend `model` cannot be used here, or `None` when it can.
pub fn model_unmet(model: &str, judge: &Judge) -> Option<String> {
    match model {
        CLAUDE_P => find_on_path(CLAUDE_PROGRAM)
            .is_none()
            .then(|| format!("model {model}: `{CLAUDE_PROGRAM}` is not on PATH")),
        HS_DECIDE => (!reachable(&url_host(&judge.decide_url))).then(|| {
            format!(
                "model {model}: judge.decide_url {} is not reachable",
                judge.decide_url
            )
        }),
        _ => Some(format!("model {model}: unknown backend")),
    }
}

/// `model claude-p, network host:port`: the needs as written in the rule.
pub fn describe(needs: &Needs) -> String {
    needs
        .model
        .iter()
        .map(|model| format!("model {model}"))
        .chain(needs.network.iter().map(|host| format!("network {host}")))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `host:port` of an `http://` URL, with port 80 when it names none.
fn url_host(url: &str) -> String {
    let authority = url
        .strip_prefix("http://")
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or_default();
    let has_port = authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    if has_port {
        authority.to_owned()
    } else {
        format!("{authority}:80")
    }
}

fn reachable(host: &str) -> bool {
    host.to_socket_addrs().is_ok_and(|mut addrs| {
        addrs.any(|addr| TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).is_ok())
    })
}
