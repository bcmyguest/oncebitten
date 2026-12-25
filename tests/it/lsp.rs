use crate::support;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};
use support::{both, code, stdout, Repo};
use url::Url;

const BAD: &str = "import datetime\n\nx = datetime.datetime.utcnow()\n";
const FIXED: &str = "import datetime\n\nx = datetime.datetime.now(datetime.UTC)\n";
const WAIT: Duration = Duration::from_secs(30);

/// An `oncebitten lsp` process driven over stdio with Content-Length frames.
struct Server {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
}

impl Server {
    fn start(repo: &Repo) -> Self {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut command = Command::new(env!("CARGO_BIN_EXE_oncebitten"));
        command
            .arg("lsp")
            .current_dir(repo.project())
            .env_clear()
            .env("PATH", path)
            .env("HOME", repo.root.path().join("home"))
            .env("XDG_CONFIG_HOME", repo.root.path().join("xdg-config"))
            .env("XDG_DATA_HOME", repo.root.path().join("data"))
            .env(
                "GIT_CONFIG_GLOBAL",
                repo.root.path().join("empty.gitconfig"),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for var in ["SYSTEMROOT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(var) {
                command.env(var, value);
            }
        }
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let (sender, messages) = mpsc::channel();
        thread::spawn(move || {
            while let Some(message) = read_frame(&mut reader) {
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        let mut server = Server {
            child,
            stdin,
            messages,
        };
        server.send(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"processId": null, "rootUri": Url::from_directory_path(repo.project()).unwrap(), "capabilities": {}}
        }));
        let reply = server.next(|message| message["id"] == 1);
        assert!(
            reply["result"]["capabilities"]["textDocumentSync"].is_object(),
            "{reply}"
        );
        server.send(&json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
        server
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn next(&self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let message = self
                .messages
                .recv_timeout(WAIT)
                .expect("server sent no matching message");
            if wanted(&message) {
                return message;
            }
        }
    }

    fn open(&mut self, path: &Path, text: &str) -> Vec<Value> {
        let uri = uri(path);
        self.send(&json!({
            "jsonrpc": "2.0", "method": "textDocument/didOpen",
            "params": {"textDocument": {"uri": uri, "languageId": "python", "version": 1, "text": text}}
        }));
        self.diagnostics(&uri)
    }

    fn change(&mut self, path: &Path, version: i32, text: &str) -> Vec<Value> {
        let uri = uri(path);
        self.send(&json!({
            "jsonrpc": "2.0", "method": "textDocument/didChange",
            "params": {"textDocument": {"uri": uri, "version": version}, "contentChanges": [{"text": text}]}
        }));
        self.diagnostics(&uri)
    }

    fn diagnostics(&self, uri: &str) -> Vec<Value> {
        let message = self.next(|message| {
            message["method"] == "textDocument/publishDiagnostics"
                && message["params"]["uri"] == uri
        });
        message["params"]["diagnostics"].as_array().unwrap().clone()
    }

    fn stop(mut self) {
        self.send(&json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown"}));
        self.next(|message| message["id"] == 2);
        self.send(&json!({"jsonrpc": "2.0", "method": "exit"}));
        let status = self.child.wait().unwrap();
        assert!(status.success(), "{status:?}");
    }
}

fn read_frame(reader: &mut impl BufRead) -> Option<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.parse().ok();
        }
    }
    let mut body = vec![0; length?];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn uri(path: &Path) -> String {
    Url::from_file_path(path).unwrap().to_string()
}

fn utcnow_repo() -> Repo {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "active");
    repo.write("README.md", "test\n");
    repo.commit_all("init");
    repo
}

/// `(rule id, 1-based line, first message line)` of each diagnostic.
fn summary(diagnostics: &[Value]) -> Vec<(String, u64, String)> {
    let mut rows: Vec<_> = diagnostics
        .iter()
        .map(|diagnostic| {
            (
                diagnostic["code"].as_str().unwrap().to_owned(),
                diagnostic["range"]["start"]["line"].as_u64().unwrap() + 1,
                diagnostic["message"]
                    .as_str()
                    .unwrap()
                    .lines()
                    .next()
                    .unwrap()
                    .to_owned(),
            )
        })
        .collect();
    rows.sort();
    rows
}

#[test]
fn a_file_name_with_brackets_is_checked() {
    let repo = utcnow_repo();
    let file = repo.project().join("src/[id].py");
    repo.write("src/[id].py", BAD);
    let mut server = Server::start(&repo);

    assert!(uri(&file).ends_with("/[id].py"), "{}", uri(&file));
    assert_eq!(server.open(&file, BAD).len(), 1);
    assert!(server.change(&file, 2, FIXED).is_empty());
    server.stop();
}

#[test]
fn bad_file_gets_the_rule_diagnostic_and_the_fix_clears_it() {
    let repo = utcnow_repo();
    let file = repo.project().join("src/app.py");
    repo.write("src/app.py", BAD);
    let mut server = Server::start(&repo);

    let diagnostics = server.open(&file, BAD);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    let diagnostic = &diagnostics[0];
    assert_eq!(diagnostic["code"], "py-utcnow");
    assert_eq!(diagnostic["source"], "oncebitten");
    assert_eq!(diagnostic["severity"], 1);
    assert_eq!(
        diagnostic["range"],
        json!({"start": {"line": 2, "character": 4}, "end": {"line": 2, "character": 30}})
    );
    assert!(diagnostic["message"]
        .as_str()
        .unwrap()
        .starts_with("use datetime.now(UTC)"));
    let rule_dir = diagnostic["data"]["rule_dir"].as_str().unwrap();
    assert!(
        Path::new(rule_dir).join("rule.toml").is_file(),
        "{rule_dir}"
    );
    assert!(diagnostic["codeDescription"]["href"]
        .as_str()
        .unwrap()
        .starts_with("file://"));

    repo.write("src/app.py", FIXED);
    assert_eq!(server.change(&file, 2, FIXED), Vec::<Value>::new());
    server.stop();
}

#[test]
fn diagnostics_match_what_check_reports() {
    let repo = utcnow_repo();
    let text = format!("{BAD}y = datetime.datetime.utcnow()\n");
    repo.write("src/app.py", &text);
    let check = repo.run(&["check"], &[]);
    assert_eq!(code(&check), 1, "{}", both(&check));
    let mut from_check: Vec<(String, u64, String)> = stdout(&check)
        .lines()
        .map(|line| {
            let (id, rest) = line.split_once(": ").unwrap();
            let mut parts = rest.splitn(3, ':');
            assert_eq!(parts.next().unwrap(), "src/app.py");
            let number = parts.next().unwrap().parse().unwrap();
            let message = parts.next().unwrap().trim().to_owned();
            (id.to_owned(), number, message)
        })
        .collect();
    from_check.sort();
    assert_eq!(from_check.len(), 2, "{from_check:?}");

    let mut server = Server::start(&repo);
    let diagnostics = server.open(&repo.project().join("src/app.py"), &text);
    assert_eq!(summary(&diagnostics), from_check);
    server.stop();
}

#[test]
fn baselined_finding_is_suppressed_and_a_new_one_is_not() {
    let repo = utcnow_repo();
    repo.write("src/old.py", BAD);
    repo.commit_all("old violation");
    let update = repo.run(&["baseline", "update", "--yes"], &[]);
    assert_eq!(code(&update), 0, "{}", both(&update));
    let mut server = Server::start(&repo);

    let file = repo.project().join("src/old.py");
    assert_eq!(server.open(&file, BAD), Vec::<Value>::new());

    let grown = format!("{BAD}y = datetime.utcnow()\n");
    let diagnostics = server.change(&file, 2, &grown);
    assert_eq!(
        summary(&diagnostics),
        vec![(
            "py-utcnow".to_owned(),
            4,
            "use datetime.now(UTC)".to_owned()
        )]
    );
    server.stop();
}

#[test]
fn excepted_and_rule_fixture_files_get_no_diagnostics() {
    let repo = utcnow_repo();
    let add = repo.run_with_yes(&[
        "exception",
        "add",
        "py-utcnow",
        "--paths",
        "legacy/**",
        "--reason",
        "vendored",
        "--expires",
        "2999-01-01",
    ]);
    assert_eq!(code(&add), 0, "{}", both(&add));
    repo.write("legacy/app.py", BAD);
    let mut server = Server::start(&repo);
    assert_eq!(
        server.open(&repo.project().join("legacy/app.py"), BAD),
        Vec::<Value>::new()
    );
    let fixture = repo.rule_dir("py-utcnow").join("fixtures/bad.py");
    let text = std::fs::read_to_string(&fixture).unwrap();
    assert_eq!(server.open(&fixture, &text), Vec::<Value>::new());
    server.stop();
}

#[test]
fn diff_rule_fires_on_a_trigger_file_until_the_required_change_exists() {
    let repo = Repo::new();
    repo.add_example("arch-diagram", "active");
    repo.write("README.md", "test\n");
    let base = repo.commit_all("init");
    repo.git(&["update-ref", "refs/remotes/origin/HEAD", &base]);
    let text = "pub fn f() {}\n";
    repo.write("src/lib.rs", text);
    let file = repo.project().join("src/lib.rs");
    let mut server = Server::start(&repo);

    let diagnostics = server.open(&file, text);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0]["code"], "arch-diagram");
    assert!(diagnostics[0]["message"]
        .as_str()
        .unwrap()
        .starts_with("changed src/lib.rs without a change matching"));

    repo.write("docs/architecture/modules.svg", "<svg/>\n");
    assert_eq!(server.change(&file, 2, text), Vec::<Value>::new());
    server.stop();
}

#[cfg(unix)]
#[test]
fn native_rule_with_files_reports_each_located_output_line() {
    let repo = Repo::new();
    repo.add_rule(
        "no-todo",
        r#"id = "no-todo"
description = "Resolve TODOs before pushing."
mode = "block"
status = "active"
engine = "native"
command = ["sh", "-c", 'grep -n TODO "$1" | sed "s|^|$1:|" >&2; grep -q TODO "$1" && exit 3; exit 0', "sh", "{files}"]
files = ["**/*.py"]
fired_exit_codes = [3]
"#,
    );
    repo.write("README.md", "test\n");
    repo.commit_all("init");
    let text = "a = 1\n# TODO one\nb = 2\n# TODO two\n";
    repo.write("src/app.py", text);
    let mut server = Server::start(&repo);
    let diagnostics = server.open(&repo.project().join("src/app.py"), text);
    assert_eq!(
        summary(&diagnostics),
        vec![
            (
                "no-todo".to_owned(),
                2,
                "src/app.py:2:# TODO one".to_owned()
            ),
            (
                "no-todo".to_owned(),
                4,
                "src/app.py:4:# TODO two".to_owned()
            ),
        ]
    );
    server.stop();
}
