//! A rule's `[needs]`: the model backends and network hosts it requires, and whether this machine meets them.

use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::engine::native::find_on_path;
use crate::rule::Needs;

/// Model backends: the name `[needs].model` takes, and the program that serves it.
pub const MODELS: &[(&str, &str)] = &[("claude-p", "claude")];
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Each unmet need, in words. Empty when every need is met.
pub fn unmet(needs: &Needs) -> Vec<String> {
    let mut missing = Vec::new();
    if let Some(model) = &needs.model {
        let program = MODELS
            .iter()
            .find(|(name, _)| name == model)
            .map_or(model.as_str(), |(_, program)| program);
        if find_on_path(program).is_none() {
            missing.push(format!("model {model}: `{program}` is not on PATH"));
        }
    }
    for host in &needs.network {
        if !reachable(host) {
            missing.push(format!("network {host}: not reachable"));
        }
    }
    missing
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

fn reachable(host: &str) -> bool {
    host.to_socket_addrs().is_ok_and(|mut addrs| {
        addrs.any(|addr| TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).is_ok())
    })
}
