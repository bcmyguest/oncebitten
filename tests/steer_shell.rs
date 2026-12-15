use std::path::Path;

use oncebitten::host::Host;
use oncebitten::rule::{load_rule, Check, Steer};
use oncebitten::steer::{self, Decision, Matcher, SteerEvent};
use serde_json::{json, Value};

const NPM_RULE: &str = "id = \"no-npm-install\"\ndescription = \"Use pnpm.\"\nmode = \"steer\"\n\
status = \"active\"\nengine = \"steer\"\n[steer]\naction = \"deny\"\nmessage = \"Use pnpm.\"\n\
[steer.trigger]\ntool = \"Bash\"\ncommand = '^npm\\s+(i|install|ci)\\b'\n";
const PUSH_RULE: &str =
    "id = \"no-push\"\ndescription = \"Ask before pushing.\"\nmode = \"steer\"\n\
status = \"active\"\nengine = \"steer\"\n[steer]\naction = \"deny\"\nmessage = \"Ask first.\"\n\
[steer.trigger]\ntool = \"Bash\"\ncommand = '^git\\s+push\\b'\n";

const WRAPPED_NPM: &[&str] = &[
    "npm i",
    "bash -c 'npm i'",
    "sh -lc \"npm install left-pad\"",
    "zsh -c 'bash -c \"npm ci\"'",
    "dash -e -c 'npm i'",
    "fish -c 'npm i'",
    "sudo npm i",
    "sudo -u node -E npm i",
    "doas npm i",
    "env X=1 npm i",
    "/usr/bin/env -i PATH=/bin npm i",
    "X=1 Y=2 npm i",
    "timeout 60 npm i",
    "timeout -s KILL 5m npm i",
    "nice -n 5 npm i",
    "nohup npm i &",
    "time npm i",
    "command npm i",
    "exec npm i",
    "xargs npm i < pkgs.txt",
    "cat pkgs.txt | xargs -n 1 npm i",
    "flock /tmp/lock npm i",
    "flock /tmp/lock -c 'npm i'",
    "strace -f -o trace.txt npm i",
    "systemd-run --user --unit=x npm i",
    "setpriv --reuid 1000 npm i",
    "chroot /srv/root npm i",
    "taskset -c 0 npm i",
    "prlimit --nofile=10 npm i",
    "busybox env npm i",
    "su -c 'npm i' node",
    "script -qc 'npm i' /dev/null",
    "cd web && npm i",
    "npm run build; npm i",
    "false || npm i",
    "npm i 2>&1 | tee install.log",
    "(cd web; npm i)",
    "{ npm i; }",
    "echo $(npm i)",
    "echo \"$(npm ci)\"",
    "echo `npm i`",
    "if true; then npm i; fi",
    "ls\nnpm i",
    "eval 'npm i'",
    "find . -name package.json -execdir npm i \\;",
    "sudo bash -c \"cd web && env CI=1 timeout 60 npm ci\"",
];

const WRAPPED_PUSH: &[&str] = &[
    "git push",
    "git -C repo push origin main",
    "git -c core.sshCommand=ssh --no-pager push",
    "cd repo && git -C . push --force",
    "bash -c 'git -C /src push'",
];

const NOT_NPM: &[&str] = &[
    "pnpm install",
    "echo npm i",
    "echo 'cd x && npm i'",
    "git commit -m \"npm i; sudo npm i\"",
    "grep -rn 'npm install' docs",
    "cat <<'EOF'\nnpm i\nEOF",
    "git commit -m \"$(cat <<'EOF'\nDon't run npm i\nnpm i\nEOF\n)\"",
    "# npm i\nls",
    "command -v npm",
];

const NOT_SUDO: &[&str] = &[
    "git commit -m \"fix; sudo rm\"",
    "echo 'a && sudo b'",
    "cat <<EOF\nsudo apt install jq\nEOF",
];

const OPAQUE_NPM: &[&str] = &[
    "ssh host 'cd app && npm ci'",
    "docker exec web npm i",
    "kubectl exec pod -- npm i",
    "python3 -c \"import os; os.system('npm i')\"",
    "node -e \"require('child_process').execSync('npm i')\"",
    "eval \"$PREFIX npm ci\"",
    "$PM install; ssh h npm i",
];

const OPAQUE_SKIP: &[&str] = &[
    "ssh host ls",
    "docker exec web pnpm i",
    "python3 -c 'print(1)'",
    "$CMD",
];

fn steer_of(toml: &str) -> Steer {
    let root = tempfile::TempDir::new().unwrap();
    let id = toml[6..].split('"').next().unwrap();
    let dir = root.path().join(id);
    std::fs::create_dir_all(dir.join("fixtures")).unwrap();
    std::fs::write(dir.join("rule.toml"), toml).unwrap();
    let bad = r#"{"event": "tool", "tool": "Bash", "command": "x"}"#;
    std::fs::write(dir.join("fixtures/bad.json"), bad).unwrap();
    std::fs::write(dir.join("fixtures/fixed.json"), bad).unwrap();
    match load_rule(&dir)
        .unwrap_or_else(|error| panic!("{error:#}"))
        .check
    {
        Check::Steer(steer) => steer,
        other => panic!("expected steer, got {other:?}"),
    }
}

fn bash(command: &str) -> SteerEvent {
    SteerEvent::Tool {
        tool: "Bash".into(),
        command: Some(command.into()),
        paths: Vec::new(),
    }
}

fn sudo_example() -> Steer {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/no-sudo");
    match load_rule(&dir).unwrap().check {
        Check::Steer(steer) => steer,
        other => panic!("expected steer, got {other:?}"),
    }
}

/// Commands whose match is not `want`, so a failure lists every slip at once.
fn wrong(steer: &Steer, commands: &[&str], want: bool) -> Vec<String> {
    let matcher = Matcher::new(steer).unwrap();
    commands
        .iter()
        .filter(|command| matcher.matches(&bash(command)) != want)
        .map(|command| format!("{command:?}"))
        .collect()
}

#[test]
fn trigger_sees_through_wrappers_and_lists() {
    let slipped = wrong(&steer_of(NPM_RULE), WRAPPED_NPM, true);
    assert!(slipped.is_empty(), "slipped past ^npm: {slipped:#?}");
}

#[test]
fn trigger_normalises_git_global_options() {
    let slipped = wrong(&steer_of(PUSH_RULE), WRAPPED_PUSH, true);
    assert!(slipped.is_empty(), "slipped past ^git push: {slipped:#?}");
}

#[test]
fn trigger_ignores_quoted_text_heredocs_and_comments() {
    let wrongly = wrong(&steer_of(NPM_RULE), NOT_NPM, false);
    assert!(wrongly.is_empty(), "matched ^npm wrongly: {wrongly:#?}");
}

#[test]
fn shipped_no_sudo_ignores_quoted_text_and_sees_wrappers() {
    let sudo = sudo_example();
    let wrongly = wrong(&sudo, NOT_SUDO, false);
    assert!(wrongly.is_empty(), "no-sudo matched wrongly: {wrongly:#?}");
    let slipped = wrong(
        &sudo,
        &["xargs sudo rm", "bash -c 'sudo id'", "echo $(sudo id)"],
        true,
    );
    assert!(slipped.is_empty(), "slipped past no-sudo: {slipped:#?}");
}

#[test]
fn opaque_commands_pass_by_default() {
    let wrongly = wrong(&steer_of(NPM_RULE), OPAQUE_NPM, false);
    assert!(
        wrongly.is_empty(),
        "matched opaque by default: {wrongly:#?}"
    );
}

#[test]
fn on_opaque_deny_refuses_a_hidden_match() {
    let steer = steer_of(&NPM_RULE.replace("message", "on_opaque = \"deny\"\nmessage"));
    let slipped = wrong(&steer, OPAQUE_NPM, true);
    assert!(slipped.is_empty(), "opaque slipped: {slipped:#?}");
    let wrongly = wrong(&steer, OPAQUE_SKIP, false);
    assert!(
        wrongly.is_empty(),
        "opaque without the pattern matched: {wrongly:#?}"
    );
    let decision = steer::decide(&bash("ssh host npm i"), [("no-npm-install", &steer)]);
    assert_eq!(decision.deny.len(), 1, "{decision:?}");
}

#[test]
fn on_opaque_ask_asks_and_a_plain_match_keeps_the_action() {
    let toml = NPM_RULE
        .replace("action = \"deny\"", "action = \"inform\"")
        .replace("message", "on_opaque = \"ask\"\nmessage");
    let steer = steer_of(&toml);
    let opaque = steer::decide(&bash("docker exec web npm i"), [("r", &steer)]);
    assert_eq!(
        (opaque.ask.len(), opaque.deny.len(), opaque.inform.len()),
        (1, 0, 0),
        "{opaque:?}"
    );
    let plain = steer::decide(&bash("sudo npm i"), [("r", &steer)]);
    assert_eq!(
        (plain.ask.len(), plain.deny.len(), plain.inform.len()),
        (0, 0, 1),
        "{plain:?}"
    );
}

#[test]
fn on_opaque_needs_a_command_trigger() {
    let toml = "id = \"r\"\ndescription = \"d\"\nmode = \"steer\"\nstatus = \"active\"\n\
engine = \"steer\"\n[steer]\non_opaque = \"deny\"\nmessage = \"m\"\n[steer.trigger]\nprompt = \"x\"\n";
    let root = tempfile::TempDir::new().unwrap();
    let dir = root.path().join("r");
    std::fs::create_dir_all(dir.join("fixtures")).unwrap();
    std::fs::write(dir.join("rule.toml"), toml).unwrap();
    for name in ["bad", "fixed"] {
        std::fs::write(
            dir.join(format!("fixtures/{name}.json")),
            r#"{"event": "prompt", "prompt": "x"}"#,
        )
        .unwrap();
    }
    let error = format!("{:#}", load_rule(&dir).unwrap_err());
    assert!(error.contains("on_opaque"), "{error}");
}

#[test]
fn ask_renders_where_the_host_can_ask_and_denies_elsewhere() {
    let decision = Decision {
        ask: vec!["oncebitten r: m".to_owned()],
        ..Decision::default()
    };
    let event = bash("ssh h npm i");
    let out = |host| -> Value {
        serde_json::from_str(&steer::render(host, &event, &decision).unwrap()).unwrap()
    };
    assert_eq!(
        out(Host::Claude)["hookSpecificOutput"]["permissionDecision"],
        json!("ask")
    );
    assert_eq!(out(Host::Copilot)["permissionDecision"], json!("ask"));
    assert_eq!(
        out(Host::Codex)["hookSpecificOutput"]["permissionDecision"],
        json!("deny")
    );
    assert_eq!(out(Host::Cursor)["permission"], json!("deny"));
    assert_eq!(out(Host::Pi)["deny"], json!("oncebitten r: m"));
}

#[test]
fn shipped_steer_examples_still_prove() {
    for id in ["no-sudo", "no-foreground-wait"] {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join(id);
        let rule = load_rule(&dir).unwrap();
        let Check::Steer(steer) = &rule.check else {
            panic!("{id} is not a steer rule");
        };
        assert_eq!(
            steer::replay(&dir, steer),
            oncebitten::replay::Verdict::Proven,
            "{id}"
        );
    }
}
