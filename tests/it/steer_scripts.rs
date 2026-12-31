//! A steer rule judges the commands of a script that the command line runs.

use std::collections::BTreeMap;
use std::fs;

use oncebitten::config::Inputs;
use oncebitten::host::Host;
use oncebitten::replay::Verdict;
use oncebitten::rule::{load_rule, Check};
use oncebitten::scripts;
use oncebitten::steer;
use oncebitten::store::Store;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::support::Repo;

const RULE: &str = "id = \"no-stash\"\ndescription = \"Commit instead.\"\nmode = \"steer\"\n\
status = \"active\"\nengine = \"steer\"\n[steer]\naction = \"deny\"\nmessage = \"Commit instead.\"\n";
const TRIGGER: &str = "[steer.trigger]\ntool = \"Bash\"\ncommand = '^git\\s+stash\\b'\n";
const CLEAN: &str =
    "#!/bin/sh\nset -e\n\n# tidy up\ncd \"$(git rev-parse --show-toplevel)\"\ngit stash\n";

struct Project(Repo);

impl Project {
    /// A repository whose rule refuses `git stash`; `extra` goes into its `[steer]` table.
    fn new(extra: &str, trigger: &str) -> Project {
        let repo = Repo::new();
        let dir = repo.local_rule_dir("no-stash");
        fs::create_dir_all(dir.join("fixtures")).unwrap();
        fs::write(dir.join("rule.toml"), format!("{RULE}{extra}{trigger}")).unwrap();
        for (name, command) in [("bad", "git stash"), ("fixed", "git status")] {
            fs::write(dir.join(format!("fixtures/{name}.json")), event(command)).unwrap();
        }
        repo.write("scripts/clean.sh", CLEAN);
        Project(repo)
    }

    fn hook(&self, command: &str) -> Value {
        let root = self.0.root.path();
        let vars = [
            ("HOME", root.to_path_buf()),
            ("XDG_DATA_HOME", root.join("data")),
            ("XDG_CONFIG_HOME", root.join("config")),
        ];
        let inputs = Inputs {
            cwd: self.0.project(),
            vars: vars
                .map(|(name, path)| (name.to_owned(), path.to_str().unwrap().to_owned()))
                .into(),
        };
        let payload = json!({
            "hook_event_name": "PreToolUse", "tool_name": "Bash", "session_id": "s1",
            "cwd": self.0.project(), "tool_input": { "command": command },
        });
        let output = steer::run(Host::Claude, &payload.to_string(), &inputs).unwrap();
        output.map_or(Value::Null, |text| {
            serde_json::from_str::<Value>(&text).unwrap()["hookSpecificOutput"].clone()
        })
    }

    fn assert_refused(&self, command: &str, part: &str) {
        let said = self.hook(command);
        assert_eq!(said["permissionDecision"], "deny", "{command}: {said}");
        let reason = said["permissionDecisionReason"].as_str().unwrap();
        assert!(reason.contains(part), "{command}: {part}: {reason}");
    }

    fn assert_silent(&self, commands: &[&str]) {
        for command in commands {
            assert_eq!(self.hook(command), Value::Null, "{command}");
        }
    }
}

fn event(command: &str) -> String {
    json!({ "event": "tool", "tool": "Bash", "command": command }).to_string()
}

fn project() -> Project {
    Project::new("", TRIGGER)
}

#[test]
fn a_command_in_a_script_is_refused_with_its_file_and_line() {
    let project = project();
    let repo = &project.0;
    repo.write("tool", "#!/usr/bin/env -S bash -e\ntrue && git stash\n");
    repo.write(
        "scripts/outer.sh",
        "echo a\n(\n  sudo ./scripts/clean.sh\n)\n",
    );
    for command in [
        "./scripts/clean.sh",
        "bash scripts/clean.sh",
        "bash -eu -o pipefail scripts/clean.sh now",
        "sh ./scripts/clean.sh",
        "zsh scripts/clean.sh",
        "dash scripts/clean.sh",
        "source scripts/clean.sh",
        ". ./scripts/clean.sh",
        "true && sudo env A=1 ./scripts/clean.sh | cat",
        "chmod +x scripts/clean.sh && ./scripts/clean.sh",
        "cp scripts/clean.sh copy && ./scripts/clean.sh",
        "bash -c 'if true; then ./scripts/clean.sh; fi'",
        "./scripts/outer.sh",
    ] {
        project.assert_refused(
            command,
            "oncebitten local/no-stash: blocked: scripts/clean.sh:6 runs `git stash`. Commit instead.",
        );
    }
    project.assert_refused("cd scripts && ./clean.sh", "scripts/clean.sh:6 runs");
    project.assert_refused(
        "git fetch; cd scripts || exit; ./clean.sh",
        "clean.sh:6 runs",
    );
    project.assert_refused("./tool", "blocked: tool:2 runs `git stash`");
    let absolute = repo.project().join("tool");
    project.assert_refused(&format!("'{}'", absolute.display()), "blocked: tool:2 runs");
    project.assert_refused("git stash", "oncebitten local/no-stash: Commit instead.");
}

#[test]
fn a_script_that_does_not_run_the_command_passes() {
    let project = project();
    project.0.write("ok.sh", "# git stash\necho 'git stash'\n");
    project.assert_silent(&[
        "./ok.sh",
        "bash ok.sh",
        "cat scripts/clean.sh",
        "bash -n scripts/clean.sh",
        "clean.sh",
    ]);
}

#[test]
fn lines_are_counted_across_every_form() {
    let project = project();
    let script = "#!/bin/bash\nx=$((1 << 2))\n((x << 1))\ncat <<EOF\ngit stash\nEOF\necho \"a\nb\" \\\n  c\nfor f in *; do\n  case $f in\n    *.x) echo `date` $(\n      git stash\n    ) ;;\n  esac\ndone\n";
    project.0.write("x.sh", script);
    project.assert_refused("./x.sh", "x.sh:13 runs `git stash`");
    project
        .0
        .write("y.sh", "a() {\n  bash -c 'true\n  git stash'\n}\r\n");
    project.assert_refused("./y.sh", "y.sh:2 runs `git stash`");
}

#[test]
fn a_package_script_is_read_with_its_pre_and_post_scripts() {
    let project = project();
    let repo = &project.0;
    let package = json!({
        "name": "x",
        "config": {"build": "no"},
        "scripts": {
            "prebuild": "git stash",
            "build": "vite",
            "lint": "eslint .",
            "postlint": "npm run tidy",
            "tidy": "echo \"a\" && ./scripts/clean.sh",
            "again": "npm run again",
        },
    });
    repo.write(
        "package.json",
        &serde_json::to_string_pretty(&package).unwrap(),
    );
    repo.write("web/src/a.js", "");
    for command in [
        "npm run build",
        "pnpm run build",
        "yarn run build",
        "npm run --silent build -- --watch",
        "npm run-script build",
        "cd web/src && npm run build",
    ] {
        project.assert_refused(command, "package.json:7 runs `git stash`");
    }
    project.assert_refused("cd web && npm run lint", "scripts/clean.sh:6 runs");
    project.assert_silent(&["npm run again", "npm run", "npm run none", "npm install"]);
}

#[test]
fn a_script_that_cannot_be_read_counts_as_opaque() {
    let project = Project::new("on_opaque = \"ask\"\n", TRIGGER);
    let repo = &project.0;
    let long = format!("git stash\n{}", "# long\n".repeat(60_000));
    repo.write("large.sh", &long);
    repo.write("binary.sh", "git stash\n\0");
    repo.write("tool.py", "#!/usr/bin/env python3\ngit stash\n");
    repo.write("package.json", "{\"scripts\": ");
    repo.write("dir.sh/x", "");
    for script in [
        "bash missing.sh",
        "./missing.sh",
        "bash \"$DIR/clean.sh\"",
        "cd \"$DIR\" && ./scripts/clean.sh",
        "bash large.sh",
        "bash binary.sh",
        "./tool.py",
        "bash dir.sh",
        "source missing.sh",
        "npm run build",
        "npm --prefix scripts run build",
        "fish scripts/clean.sh",
        "echo 'echo a' > scripts/clean.sh; bash scripts/clean.sh",
        "curl -so scripts/clean.sh https://example.com/x && ./scripts/clean.sh",
        "cat x | sudo tee scripts/clean.sh && ./scripts/clean.sh",
        "cp x.sh scripts/clean.sh && ./scripts/clean.sh",
        "cp clean.sh scripts && ./scripts/clean.sh",
        "sed -i s/a/b/ scripts/clean.sh && ./scripts/clean.sh",
    ] {
        project.assert_silent(&[script]);
        let said = project.hook(&format!("{script} git stash"));
        assert_eq!(said["permissionDecision"], "ask", "{script}: {said}");
    }
}

#[test]
fn a_program_run_by_its_path_is_no_script() {
    let project = Project::new("on_opaque = \"ask\"\n", TRIGGER);
    project
        .0
        .write("program", &format!("\0{}", "x".repeat(300_000)));
    project.assert_silent(&["./program git stash"]);
    let said = project.hook("bash program git stash");
    assert_eq!(said["permissionDecision"], "ask", "{said}");
}

#[test]
fn each_call_of_an_unreadable_script_in_a_script_counts() {
    let project = Project::new("on_opaque = \"ask\"\n", TRIGGER);
    let repo = &project.0;
    repo.write("tool.py", "#!/usr/bin/env python3\n");
    repo.write("x.sh", "./tool.py a\n./tool.py git stash\n");
    let said = project.hook("./x.sh");
    assert_eq!(said["permissionDecision"], "ask", "{said}");
}

#[test]
fn a_sourced_script_moves_the_shell_and_a_run_one_does_not() {
    let project = project();
    let repo = &project.0;
    repo.write("go.sh", "cd scripts\n");
    project.assert_refused(". ./go.sh && ./clean.sh", "scripts/clean.sh:6 runs");
    project.assert_silent(&["./go.sh && ./clean.sh"]);
}

#[test]
fn a_rule_for_the_main_checkout_judges_where_the_script_acts() {
    let project = Project::new("on_opaque = \"ask\"\n", TRIGGER);
    let repo = &project.0;
    let file = repo.local_rule_dir("no-stash").join("rule.toml");
    let rule = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("checkout = \"main\"\n{rule}")).unwrap();
    let away = repo.root.path().join("away");
    fs::create_dir(&away).unwrap();
    repo.write("away.sh", &format!("cd '{}'\ngit stash\n", away.display()));
    project.assert_refused("./scripts/clean.sh", "scripts/clean.sh:6 runs");
    project.assert_silent(&["./away.sh"]);
    let said = project.hook("bash missing.sh git stash");
    assert_eq!(said["permissionDecision"], "ask", "{said}");
}

#[test]
fn an_ignore_comment_in_the_script_holds_and_warns() {
    let project = project();
    let repo = &project.0;
    let comment = "# oncebitten-ignore no-stash: a scratch checkout";
    repo.write("above.sh", &format!("echo é\n{comment}\ngit stash\n"));
    repo.write("beside.sh", &format!("git stash {comment}\n"));
    for (script, line) in [("above.sh", 2), ("beside.sh", 1)] {
        let said = project.hook(&format!("bash {script}"));
        assert_eq!(said["permissionDecision"], Value::Null, "{said}");
        let told = said["additionalContext"].as_str().unwrap();
        let place = format!("{script}:{line}: a scratch checkout");
        assert!(
            told.contains("no-stash is ignored in code at 1 place"),
            "{told}"
        );
        assert!(told.contains(&place), "{told}");
    }
    repo.write(
        "twice.sh",
        &format!("{comment}\ngit stash\ngit stash pop\n"),
    );
    project.assert_refused("./twice.sh", "twice.sh:3 runs `git stash pop`");
    repo.write("other.sh", "# oncebitten-ignore no-stash\ngit stash\n");
    project.assert_refused("./other.sh", "other.sh:2 runs");
    let said = project.hook("./other.sh");
    let told = said["additionalContext"].as_str().unwrap();
    assert!(
        told.contains("other.sh:1: this oncebitten-ignore does not count"),
        "{told}"
    );
    project.assert_refused(&format!("git stash {comment}"), "Commit instead.");
}

#[test]
fn a_pipe_inside_or_after_a_script_counts() {
    let trigger =
        "[steer.trigger]\ntool = \"Bash\"\ncommand = '^npm\\s+test'\npiped_into = '^tail\\b'\n";
    let project = Project::new("", trigger);
    let repo = &project.0;
    repo.write("test.sh", "npm test\nnpm test 2>&1 |\n  tail -5\n");
    repo.write("plain.sh", "npm test\n");
    project.assert_refused("./test.sh", "test.sh:2 runs `npm test");
    project.assert_refused("./plain.sh | tail", "plain.sh:1 runs `npm test`");
    project.assert_silent(&["./plain.sh"]);
}

#[test]
fn scripts_that_run_each_other_end() {
    let project = project();
    let repo = &project.0;
    repo.write("a.sh", "./b.sh\n");
    repo.write("b.sh", "./a.sh\nsource b.sh\ngit stash\n");
    project.assert_refused("./a.sh", "b.sh:3 runs");
    repo.write(
        "itself.sh",
        "./itself.sh\nbash itself.sh\n. ./itself.sh\ngit stash\n",
    );
    project.assert_refused("./itself.sh", "itself.sh:4 runs");
}

#[test]
fn scripts_that_fan_out_are_each_judged_once() {
    let project = project();
    let repo = &project.0;
    for at in 0..6 {
        let next = format!("./s{}.sh\n", at + 1);
        repo.write(&format!("s{at}.sh"), &(next.repeat(100) + "git status\n"));
    }
    repo.write("s6.sh", "git stash\n");
    project.assert_refused("./s0.sh", "s6.sh:1 runs");
    let line = scripts::read("./s0.sh", &repo.project(), &BTreeMap::new()).0;
    let texts = |text: &str| line.acts.iter().filter(|act| act.text == text).count();
    assert_eq!((texts("git status"), texts("git stash")), (6, 1));
}

#[test]
fn reading_scripts_stops_at_a_count() {
    let project = Project::new("on_opaque = \"deny\"\n", TRIGGER);
    let repo = &project.0;
    let mut all = String::new();
    for at in 0..300 {
        repo.write(&format!("many/{at}.sh"), "true\n");
        all += &format!("./many/{at}.sh git stash\n");
    }
    repo.write("many.sh", &all);
    project.assert_refused("./many.sh", "many.sh:256 runs `./many/255.sh git stash`");
    repo.write("dirs.sh", &"cd a; ".repeat(40_000));
    repo.write("moves.sh", &"cd a || true\ngit push\n".repeat(10_000));
    repo.write("sources.sh", &". ./s.sh\n".repeat(100));
    repo.write("s.sh", &". ./t.sh\n".repeat(100));
    repo.write("t.sh", &". ./u.sh\n".repeat(100));
    repo.write("u.sh", "true\n");
    project.assert_silent(&["./dirs.sh", "./moves.sh", "./sources.sh"]);
}

#[test]
fn text_that_nests_too_deep_is_opaque() {
    let project = Project::new("on_opaque = \"ask\"\n", TRIGGER);
    for (at, open) in ["$(", "(", "\"$("].iter().enumerate() {
        let deep = format!("{}git stash", open.repeat(80_000));
        project.0.write(&format!("{at}.sh"), &deep);
        for command in [format!("bash {at}.sh git stash"), deep] {
            assert_eq!(project.hook(&command)["permissionDecision"], "ask");
        }
        project.assert_silent(&[&format!("bash {at}.sh")]);
    }
}

#[test]
fn a_replay_does_not_read_todays_script() {
    let project = project();
    let dir = project.0.local_rule_dir("no-stash");
    let script = project.0.project().join("scripts/clean.sh");
    let fixed = event(&format!("bash '{}'", script.display()));
    fs::write(dir.join("fixtures/fixed.json"), fixed).unwrap();
    let rule = load_rule(&dir).unwrap();
    let Check::Steer(steer) = &rule.check else {
        panic!("expected a steer rule");
    };
    assert_eq!(steer::replay(&dir, steer), Verdict::Proven);
}

#[test]
fn the_store_keeps_the_line_and_nothing_of_the_script() {
    let project = project();
    let path = project.0.root.path().join("data/oncebitten/events.db");
    drop(Store::open(&path).unwrap());
    let script = "git stash push -m private-words\n";
    project.0.write("x.sh", script);
    project.assert_refused("./x.sh", "x.sh:1 runs");
    let store = Connection::open(&path).unwrap();
    let kept: String = store
        .query_row("SELECT group_concat(call) FROM refused_calls", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(kept, "./x.sh");
    drop(store);
    let bytes = fs::read(&path).unwrap();
    let words = b"private-words";
    assert!(!bytes.windows(words.len()).any(|part| part == words));
}

#[test]
fn a_secret_in_the_script_is_left_out_of_the_message() {
    let project = project();
    let token = crate::support::fake_token();
    project
        .0
        .write("x.sh", &format!("git stash push -m {token}\n"));
    project.assert_refused("./x.sh", "x.sh:1 runs `git stash push");
    assert!(!project.hook("./x.sh").to_string().contains(&token));
}
