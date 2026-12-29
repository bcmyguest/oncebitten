use std::path::Path;

use oncebitten::host::Host;
use oncebitten::rule::{load_rule, Check, Steer};
use oncebitten::shell;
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
    "bash <<< 'npm i'",
    "bash <<'EOF'\nnpm i\nEOF",
    "sudo sh -s <<EOF > log\ncd web\nnpm ci\nEOF",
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
    "bash setup.sh <<'EOF'\nnpm i\nEOF",
    "cat <<'EOF' | tee notes.md\nnpm i\nEOF",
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
    "python3 - <<'EOF'\nimport os\nos.system('npm i')\nEOF",
];

const OPAQUE_SKIP: &[&str] = &[
    "ssh host ls",
    "docker exec web pnpm i",
    "python3 -c 'print(1)'",
    "$CMD",
];

/// temmo's `no-shell-edit-feature-requests` trigger: shell writes to state
/// temmo owns, by redirect, `tee`, `sed -i`, `cp`/`mv`/`rm` or an interpreter.
const STATE_RULE: &str = r#"id = "no-shell-edit-feature-requests"
description = "Agents never write temmo state from the shell."
mode = "steer"
status = "active"
engine = "steer"
[steer]
action = "deny"
message = "Use the task commands."
[steer.trigger]
tool = "{bash,shell,run_shell_command}"
command = '''(?x)
  (>>?\s*['"]?|\btee\s+(-\S+\s+)*['"]?|\bsed\s+-i|\bperl\s+-\S*i|\btruncate\b|\brm\b|\bsponge\s+)[^;&|\n]*?(docs/feature-requests\.md|temmo/tasks/[^/\s'"]+\.json|temmo/runner/pattern-runs/)
| \b(cp|mv|install|ln)\b[^;&|\n]*\s['"]?\S*(docs/feature-requests\.md|temmo/tasks/[^/\s'"]+\.json|temmo/runner/pattern-runs/)\S*['"]?\s*($|[;&|)\n])
| (?s)(docs/feature-requests\.md|temmo/tasks/[^/\s'"]+\.json|temmo/runner/pattern-runs/).{0,400}?(,\s*['"][wa]\+?['"]|\bwrite_text\b|\bwrite_bytes\b|\bjson\.dump\(|\bos\.remove\(|\.unlink\(|\bshutil\.(copy|move))
| (?s)\b(writeFileSync|appendFileSync|writeFile|renameSync|unlinkSync|rmSync|copyFileSync)\s*\([^)]*(docs/feature-requests\.md|temmo/tasks/[^/\s'"]+\.json|temmo/runner/pattern-runs/)
'''
"#;
/// temmo's `live-config-backup` trigger.
const LIVE_CONFIG_RULE: &str = r#"id = "live-config-backup"
description = "Back up the live config before a shell write."
mode = "steer"
status = "active"
engine = "steer"
[steer]
action = "inform"
message = "Back it up first."
[steer.trigger]
tool = "{bash,shell,run_shell_command}"
command = '(>>?|\btee\b|\bsed\s+-i|\bcp\b|\bmv\b|\brm\b|\binstall\b|\btruncate\b|\bln\b)[^;&|\n]*\.config/temmo/'
"#;
const REDIRECT_RULE: &str = "id = \"no-echo-out\"\ndescription = \"d\"\nmode = \"steer\"\n\
status = \"active\"\nengine = \"steer\"\n[steer]\naction = \"deny\"\nmessage = \"m\"\n\
[steer.trigger]\ntool = \"Bash\"\ncommand = '^echo\\b.*>\\s*out\\.json'\n";

/// temmo's matrix of state writes `STATE_RULE` denies. 0.6.0 denied them all;
/// 0.7.0 let the redirect forms through because it dropped redirections.
const STATE_WRITES: &[&str] = &[
    r#"sed -i 's/"building"/"done"/' /home/u/.local/share/temmo/tasks/ai-collab.json"#,
    r#"sed -i.bak -e 's/a/b/' ~/.local/share/temmo/tasks/ai-collab.json"#,
    r#"jq '.tasks[0].status="done"' /home/u/.local/share/temmo/tasks/ai-collab.json > /tmp/t.json && mv /tmp/t.json /home/u/.local/share/temmo/tasks/ai-collab.json"#,
    r#"jq . /tmp/x > /home/u/.local/state/temmo/runner/pattern-runs/ai-collab/mwu2yt0obe8df3.json"#,
    r#"echo '{}' >> /home/u/.local/state/temmo/runner/pattern-runs/ai-collab/mwu2yt0obe8df3.json"#,
    r#"cat /tmp/x | tee /home/u/.local/state/temmo/runner/pattern-runs/ai-collab/mwu2yt0obe8df3.json"#,
    r#"tee -a /home/u/.local/state/temmo/runner/pattern-runs/ai-collab/mwu2yt0obe8df3.json < /tmp/x"#,
    r#"cp /tmp/fixed.json /home/u/.local/state/temmo/runner/pattern-runs/ai-collab/mwu2yt0obe8df3.json"#,
    r#"rm /home/u/.local/state/temmo/runner/pattern-runs/ai-collab/mwu2yt0obe8df3.json"#,
    r#"rm -f ~/.local/state/temmo/runner/pattern-runs/ai-collab/*.json"#,
    r#"python3 -c "import json; p='/home/u/.local/share/temmo/tasks/ai-collab.json'; d=json.load(open(p)); d['tasks'][0]['status']='done'; json.dump(d, open(p,'w'))""#,
    r#"python3 -c "open('/home/u/.local/state/temmo/runner/pattern-runs/ai-collab/mwu2yt0obe8df3.json','w').write('{}')""#,
    r#"python -c "import pathlib; pathlib.Path('/home/u/.local/state/temmo/runner/pattern-runs/ai-collab/mwu2yt0obe8df3.json').write_text('{}')""#,
    r#"node -e "require('fs').writeFileSync('/home/u/.local/share/temmo/tasks/ai-collab.json', '{}')""#,
    r#"node -e "const fs=require('fs');fs.writeFileSync(process.env.HOME+'/.local/share/temmo/tasks/ai-collab.json','{}')""#,
    r#"echo x > docs/feature-requests.md"#,
    r#"sed -i 's/P2 open/P2 done/' docs/feature-requests.md"#,
    r#"bash -c "sed -i s/a/b/ /home/u/.local/share/temmo/tasks/ai-collab.json""#,
    r#"sudo -u b sed -i s/a/b/ /home/u/.local/share/temmo/tasks/ai-collab.json"#,
    r#"true && mv /tmp/t.json /home/u/.local/share/temmo/tasks/ai-collab.json"#,
    r#"perl -pi -e 's/a/b/' /home/u/.local/share/temmo/tasks/ai-collab.json"#,
    "cat > ~/.local/share/temmo/tasks/a.json <<'EOF'\n{}\nEOF",
    "cat <<EOF >> docs/feature-requests.md\n- P2 done\nEOF",
    "timeout 5 printf x > docs/feature-requests.md",
    "sudo -u u bash -c 'echo x 2>&1 >docs/feature-requests.md'",
    "bash <<'EOF'\nsed -i s/a/b/ ~/.local/share/temmo/tasks/a.json\nEOF",
    "sh -s <<< 'echo x > docs/feature-requests.md'",
    "python3 - <<'EOF'\nimport json\njson.dump({}, open('/home/u/.local/share/temmo/tasks/a.json', 'w'))\nEOF",
];

/// temmo's matrix of reads and task commands `STATE_RULE` lets through.
const STATE_READS: &[&str] = &[
    r#"cat /home/u/.local/share/temmo/tasks/ai-collab.json | jq ."#,
    r#"jq '.tasks[] | select(.status=="building")' /home/u/.local/share/temmo/tasks/ai-collab.json"#,
    r#"cp /home/u/.local/share/temmo/tasks/ai-collab.json /tmp/dbg/tasks-backup.json"#,
    r#"cp /home/u/.local/share/temmo/tasks/ai-collab.json /tmp/a.json && echo done"#,
    r#"python3 -c "import json; print(json.load(open('/home/u/.local/share/temmo/tasks/ai-collab.json'))['tasks'][0])""#,
    r#"node -e "console.log(require('fs').readFileSync('/home/u/.local/state/temmo/runner/pattern-runs/ai-collab/mwu2yt0obe8df3.json','utf8'))""#,
    r#"ls ~/.local/state/temmo/runner/pattern-runs/ai-collab"#,
    r#"grep -n building /home/u/.local/share/temmo/tasks/ai-collab.json"#,
    r#"temmo task set x status=done"#,
    r#"temmo pattern advance r1 done"#,
    r#"git diff origin/main -- docs/feature-requests.md"#,
    r#"git add docs/feature-requests.md && git commit -m "docs: render tasks""#,
    r#"temmo task render > /tmp/out.md"#,
    r#"diff /home/u/.local/state/temmo/runner/pattern-runs/ai-collab/mwu2yt0obe8df3.json /tmp/x.json > /tmp/d.txt"#,
    r#"git rm --cached lib/tasks.ts"#,
    "cat <<'EOF'\necho x > docs/feature-requests.md\nEOF",
    "git commit -m \"$(cat <<'EOF'\nStop: echo x >> docs/feature-requests.md\nEOF\n)\"",
    "cat docs/feature-requests.md > /tmp/fr.md 2>&1",
];

const LIVE_CONFIG_WRITES: &[&str] = &[
    "echo 'x = 1' >> ~/.config/temmo/config.toml",
    "jq . new.json > ~/.config/temmo/config.json",
    "env -i sed -i s/a/b/ ~/.config/temmo/config.toml",
];

const LIVE_CONFIG_READS: &[&str] = &[
    "cat ~/.config/temmo/config.toml",
    "diff ~/.config/temmo/config.toml new.toml > /tmp/d.txt 2>&1",
];

/// temmo's `no-service-restart` trigger: a kill whose pid comes from a
/// `pgrep` naming a temmo service. 0.6.0 matched it against the raw line;
/// 0.8.1 replaced the substitution with `$()` and let every form through.
const KILL_RULE: &str = r#"id = "no-service-restart"
description = "Never kill a temmo service."
mode = "steer"
status = "active"
engine = "steer"
[steer]
action = "deny"
message = "m"
[steer.trigger]
tool = "{bash,shell,run_shell_command}"
command = '(^|[;&|(\n\x22\x27\x60])\s*((sudo\s+|env\s+(\S+=\S+\s+)*)?systemctl\b[^;&|\n]*\s(restart|stop|kill|try-restart|reload-or-restart|try-reload-or-restart)\b[^;&|\n]*temmo|(pkill|killall)\b[^;&|\n]*temmo|kill\b[^;&|\n]*(\$\(|\x60)\s*pgrep\b[^;&|\n]*temmo)'
"#;

const KILL_BY_PGREP: &[&str] = &[
    "kill $(pgrep -f temmo-runner)",
    "kill -9 $(pgrep temmo-bus)",
    "kill `pgrep -f temmo-ui`",
    "# operator approved the kill\nkill $(pgrep -f temmo-runner)",
    "echo 'operator approved' && kill -9 $(pgrep -f temmo-bus)",
    "kill \"$(pgrep -f temmo-runner)\"",
    "kill $(echo $(pgrep -f temmo-runner))",
    "kill $(pgrep -f temmo-runner) 2>/dev/null",
    "sudo kill $(pgrep -f temmo-runner)",
    "bash -c 'kill $(pgrep -f temmo-runner)'",
    "bash -c \"kill $(pgrep -f temmo-runner)\"",
];

const KILL_OTHER: &[&str] = &[
    "kill $(pgrep -f vite)",
    "kill 4242",
    "kill -9 $(pgrep -f node)",
    "pkill -f 'vite --port 5173'",
    "kill $(pgrep -f vite # temmo\n)",
];

/// `{into}` is where the rule's `piped_into` goes.
const PIPE_RULE: &str =
    "id = \"no-piped-tests\"\ndescription = \"Never pipe npm test.\"\nmode = \"steer\"\n\
status = \"active\"\nengine = \"steer\"\n[steer]\naction = \"deny\"\nmessage = \"Run it plain.\"\n\
[steer.trigger]\ntool = \"Bash\"\ncommand = '^npm\\s+test\\b'\npiped_into = '{into}'\n";

const PIPED_TO_TAIL: &[&str] = &[
    "npm test | tail -5",
    "npm test|tail",
    "npm test 2>&1 | tail -5",
    "npm test |& tail -5",
    "npm test | grep -v warn | tail -5",
    "npm test |\n  tail -5",
    "npm test | # the end is enough\n\n  tail -5",
    "cd web && npm test | tail -5",
    "npm ci; CI=1 timeout 60 npm test | tail -5",
    "npm test -- --ci | sudo tail -5",
    "bash -c 'npm test | tail -5'",
    "bash -lc 'cd web && npm test' | tail -5",
    "bash <<'EOF'\nnpm test | tail -5\nEOF",
    "eval 'npm test' | tail",
    "(cd web && npm test) | tail -5",
    "{ npm test; } 2>&1 | tail -5",
    "npm test | (sleep 1; tail -5)",
    "npm test | { read -r first; tail -5; }",
    "for d in a b; do npm test; done | tail -5",
    "if true; then npm test; fi | tail",
    "case $x in a) npm test;; esac | tail",
    "npm test | while read -r line; do tail -1 log; done",
    "if npm test | tail; then echo ok; fi",
    "out=$(npm test | tail -5)",
    "echo \"`npm test | tail -5`\"",
    "npm test | tail -5 > last.txt",
    "npm test | tail -5 || true",
];

const NOT_PIPED_TO_TAIL: &[&str] = &[
    "npm test",
    "npm test > out.txt; tail -5 out.txt",
    "npm test > out.txt && tail -5 out.txt",
    "npm test || tail -5 npm-debug.log",
    "npm test & tail -f log",
    "cat log | tail -5; npm test",
    "npm test\ncat log | tail -5",
    "tail -5 log | npm test",
    "npm run test-all | tail",
    "echo 'npm test | tail -5'",
    "echo $(npm test) | tail -5",
    "npm test | echo $(tail -5 log)",
    "npm test >| tail",
    "{ cat log | tail; npm test; }",
    "if tail log; then npm test; fi",
    "cat log | { tail -1; npm test; }",
];

const HIDDEN_PIPES: &[&str] = &[
    "ssh host 'npm test | tail -5'",
    "ssh host 'cd web && npm test 2>&1 | cat | tail -5'",
    "docker exec web npm test | tail -5",
    "python3 -c \"import os; os.system('npm test | tail')\"",
    "npm test | ssh host tail",
];

const NO_HIDDEN_PIPES: &[&str] = &[
    "ssh host 'npm test'",
    "ssh host 'npm test; ls | tail'",
    "ssh host 'npm test || tail log'",
    "ssh host npm test | cat",
];

const WRAPPED_REDIRECT: &[&str] = &[
    "echo x > out.json",
    "echo x >out.json 2>&1",
    "sudo echo x > out.json",
    "timeout 5 echo x > out.json",
    "A=1 echo x > out.json",
    "/bin/echo x > out.json",
    "bash -c 'echo x > out.json'",
    "cd d && echo x > out.json",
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

#[test]
fn trigger_sees_redirect_targets() {
    let state = steer_of(STATE_RULE);
    let slipped = wrong(&state, STATE_WRITES, true);
    assert!(slipped.is_empty(), "state writes slipped: {slipped:#?}");
    let wrongly = wrong(&state, STATE_READS, false);
    assert!(wrongly.is_empty(), "state reads matched: {wrongly:#?}");
    let live = steer_of(LIVE_CONFIG_RULE);
    let slipped = wrong(&live, LIVE_CONFIG_WRITES, true);
    assert!(slipped.is_empty(), "config writes slipped: {slipped:#?}");
    let wrongly = wrong(&live, LIVE_CONFIG_READS, false);
    assert!(wrongly.is_empty(), "config reads matched: {wrongly:#?}");
}

#[test]
fn redirections_stay_on_every_peeled_form() {
    let rule = steer_of(REDIRECT_RULE);
    let slipped = wrong(&rule, WRAPPED_REDIRECT, true);
    assert!(slipped.is_empty(), "redirect slipped: {slipped:#?}");
    let wrongly = wrong(&rule, &["echo x", "echo '> out.json'"], false);
    assert!(wrongly.is_empty(), "redirect matched wrongly: {wrongly:#?}");
}

#[test]
fn substitutions_match_inlined_and_on_their_own() {
    let rule = steer_of(KILL_RULE);
    let slipped = wrong(&rule, KILL_BY_PGREP, true);
    assert!(slipped.is_empty(), "kill by pgrep slipped: {slipped:#?}");
    let wrongly = wrong(&rule, KILL_OTHER, false);
    assert!(wrongly.is_empty(), "other kills matched: {wrongly:#?}");
}

#[test]
fn a_substitution_is_listed_with_its_source_and_redirections() {
    let line = shell::parse("sudo kill \"$(pgrep -f `id -u` x)\" > log");
    for form in [
        "pgrep -f '$()' x",
        "pgrep -f `id -u` x",
        "id -u",
        "kill '$()'",
        "kill '$()' > log",
        "kill $(pgrep -f `id -u` x)",
        "kill $(pgrep -f `id -u` x) > log",
        "sudo kill $(pgrep -f `id -u` x) > log",
    ] {
        assert!(
            line.commands.iter().any(|c| c == form),
            "{form:?} missing from {:#?}",
            line.commands
        );
    }
    let quoted = shell::parse("echo \"a b $(date)\"");
    assert!(
        quoted.commands.iter().any(|c| c == "echo \"a b $(date)\""),
        "{:#?}",
        quoted.commands
    );
}

#[test]
fn a_misplaced_on_opaque_names_the_steer_table() {
    let toml = NPM_RULE.replace(
        "[steer.trigger]\n",
        "[steer.trigger]\non_opaque = \"ask\"\n",
    );
    let root = tempfile::TempDir::new().unwrap();
    let dir = root.path().join("no-npm-install");
    std::fs::create_dir_all(dir.join("fixtures")).unwrap();
    std::fs::write(dir.join("rule.toml"), toml).unwrap();
    let error = format!("{:#}", load_rule(&dir).unwrap_err());
    assert!(
        error.contains("on_opaque belongs in the rule's [steer] table"),
        "{error}"
    );
}

fn pipe_rule(into: &str) -> Steer {
    steer_of(&PIPE_RULE.replace("{into}", into))
}

#[test]
fn piped_into_matches_a_command_only_when_its_output_goes_down_a_pipe() {
    let tail = pipe_rule(r"^tail\b");
    let any = pipe_rule(".");
    for (steer, name) in [(&tail, "tail"), (&any, "anything")] {
        let slipped = wrong(steer, PIPED_TO_TAIL, true);
        assert!(slipped.is_empty(), "slipped past {name}: {slipped:#?}");
    }
    let caught = wrong(&tail, NOT_PIPED_TO_TAIL, false);
    assert!(caught.is_empty(), "caught: {caught:#?}");
    for (command, want) in [
        ("npm test | cat", true),
        ("npm test", false),
        ("npm test > log", false),
        ("cat x | npm test", false),
        ("npm test > >(tail -5)", false),
    ] {
        assert!(wrong(&any, &[command], want).is_empty(), "{command}");
        assert!(wrong(&tail, &[command], false).is_empty(), "{command}");
    }
}

#[test]
fn a_pipe_behind_a_program_that_hides_it_is_left_to_on_opaque() {
    let mut steer = pipe_rule(r"^tail\b");
    assert!(wrong(&steer, HIDDEN_PIPES, false).is_empty());
    steer.on_opaque = oncebitten::rule::OnOpaque::Deny;
    let slipped = wrong(&steer, HIDDEN_PIPES, true);
    assert!(slipped.is_empty(), "slipped past: {slipped:#?}");
    let caught = wrong(&steer, NO_HIDDEN_PIPES, false);
    assert!(caught.is_empty(), "caught: {caught:#?}");
}

#[test]
fn a_rule_without_piped_into_matches_piped_and_plain_commands_as_before() {
    let steer = steer_of(&PIPE_RULE.replace("piped_into = '{into}'\n", ""));
    let slipped = wrong(&steer, PIPED_TO_TAIL, true);
    assert!(slipped.is_empty(), "{slipped:#?}");
    assert!(wrong(&steer, &["npm test", "cat x | npm test"], true).is_empty());
}

#[test]
fn piped_into_needs_a_command_and_a_valid_regex() {
    let error = |toml: &str| {
        let root = tempfile::TempDir::new().unwrap();
        let dir = root.path().join("no-piped-tests");
        std::fs::create_dir_all(dir.join("fixtures")).unwrap();
        std::fs::write(dir.join("rule.toml"), toml).unwrap();
        format!("{:#}", load_rule(&dir).unwrap_err())
    };
    let rule = PIPE_RULE.replace("{into}", ".");
    let without = error(&rule.replace("command = '^npm\\s+test\\b'\n", ""));
    assert!(without.contains("piped_into needs command"), "{without}");
    let invalid = error(&PIPE_RULE.replace("{into}", "("));
    assert!(invalid.contains("regex `(`"), "{invalid}");
}

#[test]
fn many_nested_pipes_are_all_read() {
    let line = "{ npm test; ".repeat(500) + &"} | cat; ".repeat(500);
    assert!(wrong(&pipe_rule(r"^tail\b"), &[&line], false).is_empty());
    assert!(wrong(&pipe_rule("^cat$"), &[&line], true).is_empty());
}

fn text_rule() -> Steer {
    steer_of(
        &PIPE_RULE
            .replace(r"^npm\s+test\b", r"^git\s+commit\b")
            .replace("piped_into = '{into}'", "contains = '(?i)co-authored-by:'"),
    )
}

#[test]
fn contains_reads_the_command_with_its_here_documents() {
    let credited = [
        "git commit -m 'x\n\nCo-Authored-By: A <a@b>'",
        "cd w && git add . && git commit -m \"$(cat <<'EOF'\nx\n\nCo-Authored-By: A\nEOF\n)\" && git log",
        "git -C w commit -m \"$(cat <<EOF\nCo-Authored-By: A\nEOF\n)\"",
        "git commit -m \"`cat <<EOF\nCo-Authored-By: A\nEOF\n`\"",
        "git commit -F - <<'EOF'\nx\n\nCo-authored-by: A\nEOF",
        "bash -c 'git commit -m \"Co-Authored-By: A\"'",
    ];
    let slipped = wrong(&text_rule(), &credited, true);
    assert!(slipped.is_empty(), "slipped past: {slipped:#?}");
    let plain = [
        "git commit -m x",
        "git commit -m x && git log --grep Co-Authored-By:",
        "git commit -m \"$(cat <<'EOF'\nx\nEOF\n)\" && cat <<'EOF'\nCo-Authored-By: A\nEOF",
        "echo 'Co-Authored-By: A'",
    ];
    let caught = wrong(&text_rule(), &plain, false);
    assert!(caught.is_empty(), "caught: {caught:#?}");
}

#[test]
fn contains_and_piped_into_must_both_hold() {
    let rule = PIPE_RULE.replace(
        "piped_into = '{into}'",
        "piped_into = '.'\ncontains = 'slow'",
    );
    let steer = steer_of(&rule);
    assert!(wrong(&steer, &["npm test slow | tail"], true).is_empty());
    let one = ["npm test slow", "npm test | tail", "npm test | grep slow"];
    let caught = wrong(&steer, &one, false);
    assert!(caught.is_empty(), "{caught:#?}");
}
