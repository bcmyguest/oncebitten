#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

/// A git repository in a temp directory, with oncebitten run against temp
/// HOME, config and data directories.
pub struct Repo {
    pub root: TempDir,
}

impl Repo {
    pub fn new() -> Self {
        let root = TempDir::new().unwrap();
        fs::write(root.path().join("empty.gitconfig"), "").unwrap();
        let repo = Repo { root };
        fs::create_dir_all(repo.project()).unwrap();
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Test"]);
        repo.git(&["config", "user.email", "test@example.invalid"]);
        repo.git(&["config", "core.autocrlf", "false"]);
        repo
    }

    pub fn project(&self) -> PathBuf {
        self.root.path().join("project")
    }

    pub fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(self.project())
            .env(
                "GIT_CONFIG_GLOBAL",
                self.root.path().join("empty.gitconfig"),
            )
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    pub fn write(&self, relative: &str, contents: &str) {
        let path = self.project().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    pub fn commit_all(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// Commits the working tree to `main` and merges it into `feature`, as when
    /// a rule change lands before the change it judges.
    pub fn land_on_main(&self, message: &str) {
        self.git(&["checkout", "-q", "main"]);
        self.commit_all(message);
        self.git(&["checkout", "-q", "feature"]);
        self.git(&["merge", "-q", "--no-edit", "main"]);
    }

    pub fn rule_dir(&self, id: &str) -> PathBuf {
        self.project().join(".oncebitten").join("rules").join(id)
    }

    /// Copies a shipped example into the project rules with the given status.
    pub fn add_example(&self, id: &str, status: &str) -> PathBuf {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join(id);
        let dest = self.rule_dir(id);
        copy_dir(&src, &dest);
        let toml = fs::read_to_string(dest.join("rule.toml")).unwrap();
        fs::write(
            dest.join("rule.toml"),
            toml.replace("status = \"proposed\"", &format!("status = \"{status}\"")),
        )
        .unwrap();
        dest
    }

    pub fn local_rule_dir(&self, id: &str) -> PathBuf {
        self.project()
            .join(".oncebitten")
            .join("rules.local")
            .join(id)
    }

    /// Like `add_example`, into the gitignored local layer.
    pub fn add_local_example(&self, id: &str, status: &str) -> PathBuf {
        self.ignore_local();
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join(id);
        let dest = self.local_rule_dir(id);
        copy_dir(&src, &dest);
        let toml = fs::read_to_string(dest.join("rule.toml")).unwrap();
        fs::write(
            dest.join("rule.toml"),
            toml.replace("status = \"proposed\"", &format!("status = \"{status}\"")),
        )
        .unwrap();
        dest
    }

    /// A local rule with the given `rule.toml` and placeholder diff fixtures.
    pub fn add_local_rule(&self, id: &str, body: &str) {
        self.ignore_local();
        let dir = format!(".oncebitten/rules.local/{id}");
        self.write(&format!("{dir}/rule.toml"), body);
        self.write(&format!("{dir}/fixtures/bad.diff"), "bad\n");
        self.write(&format!("{dir}/fixtures/fixed.diff"), "fixed\n");
    }

    fn ignore_local(&self) {
        self.write(".oncebitten/.gitignore", "rules.local/\n");
    }

    pub fn add_rule(&self, id: &str, body: &str) {
        let dir = format!(".oncebitten/rules/{id}");
        self.write(&format!("{dir}/rule.toml"), body);
        self.write(&format!("{dir}/fixtures/bad.diff"), "bad\n");
        self.write(&format!("{dir}/fixtures/fixed.diff"), "fixed\n");
    }

    pub fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.spawn(&self.project(), args, env, None)
    }

    /// Like `run`, from another directory, such as a linked worktree.
    pub fn run_in(&self, cwd: &Path, args: &[&str]) -> Output {
        self.spawn(cwd, args, &[], None)
    }

    /// Runs oncebitten with `input` on stdin, as an agent hook does.
    pub fn run_with_stdin(&self, args: &[&str], env: &[(&str, &str)], input: &str) -> Output {
        self.spawn(&self.project(), args, env, Some(input))
    }

    /// The secret Claude Code's permission prompt carries when the agent runs
    /// `proposals accept <id>`: what a person's yes hands to the command.
    pub fn ask_to_accept(&self, id: &str) -> String {
        let payload = serde_json::json!({
            "session_id": "s",
            "cwd": self.project(),
            "permission_mode": "default",
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": format!("oncebitten proposals accept {id}")},
        });
        let output = self.run_with_stdin(&["steer", "--host", "claude"], &[], &payload.to_string());
        let answer: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        approval_secret(&answer)
    }

    /// Runs a command that needs a person's yes, after a yes to the hook's question.
    pub fn run_with_yes(&self, args: &[&str]) -> Output {
        self.run_with_yes_in(&self.project(), args)
    }

    pub fn run_with_yes_in(&self, cwd: &Path, args: &[&str]) -> Output {
        let command = shlex::try_join([&["oncebitten"], args].concat()).unwrap();
        let payload = serde_json::json!({
            "session_id": "s",
            "cwd": cwd,
            "permission_mode": "default",
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let hook = ["steer", "--host", "claude"];
        let asked = self.spawn(cwd, &hook, &[], Some(&payload.to_string()));
        let answer: serde_json::Value = serde_json::from_slice(&asked.stdout).unwrap();
        let secret = approval_secret(&answer);
        self.spawn(cwd, args, &[("ONCEBITTEN_APPROVAL", &secret)], None)
    }

    pub fn spawn(
        &self,
        cwd: &Path,
        args: &[&str],
        env: &[(&str, &str)],
        input: Option<&str>,
    ) -> Output {
        let mut command = self.command(cwd, args, env);
        match input {
            None => command.output().unwrap(),
            Some(input) => {
                let mut child = command
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(input.as_bytes())
                    .unwrap();
                child.wait_with_output().unwrap()
            }
        }
    }

    /// Runs `line` with `sh` in a terminal and types `answer`.
    #[cfg(unix)]
    pub fn at_terminal(&self, line: &str, answer: &str, env: &[(&str, &str)]) -> String {
        let line = line.replacen("oncebitten", env!("CARGO_BIN_EXE_oncebitten"), 1);
        let args: Vec<&str> = if cfg!(target_os = "macos") {
            vec!["-q", "/dev/null", "/bin/sh", "-c", &line]
        } else {
            vec!["-qec", &line, "/dev/null"]
        };
        let mut command = Command::new("script");
        command
            .args(&args)
            .current_dir(self.project())
            .env_clear()
            .env("PATH", path_with_oncebitten())
            .env("HOME", self.root.path().join("home"))
            .env("XDG_CONFIG_HOME", self.root.path().join("xdg-config"))
            .env("XDG_DATA_HOME", self.root.path().join("data"))
            .envs(env.iter().copied());
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(answer.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        both(&output)
    }

    /// Runs oncebitten with nobody reading its stdout, as `| head` leaves it.
    pub fn run_unread(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let mut command = self.command(&self.project(), args, env);
        command.stdout(writer).output().unwrap()
    }

    fn command(&self, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_oncebitten"));
        command
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .env("PATH", path_with_oncebitten())
            .env("HOME", self.root.path().join("home"))
            .env("XDG_CONFIG_HOME", self.root.path().join("xdg-config"))
            .env("XDG_DATA_HOME", self.root.path().join("data"))
            .env(
                "GIT_CONFIG_GLOBAL",
                self.root.path().join("empty.gitconfig"),
            );
        for var in ["SYSTEMROOT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(var) {
                command.env(var, value);
            }
        }
        for (name, value) in env {
            command.env(name, value);
        }
        command
    }
}

/// `PATH` as an install leaves it: the built oncebitten first.
pub fn path_with_oncebitten() -> std::ffi::OsString {
    let built = Path::new(env!("CARGO_BIN_EXE_oncebitten"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(built.parent().unwrap().to_owned());
    std::env::join_paths(dirs.chain(std::env::split_paths(&path))).unwrap()
}

pub fn copy_dir(src: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dest.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// A made-up GitHub token, put together here so no scanner takes a file for a leak.
pub fn fake_token() -> String {
    format!("ghp_{}", "Hunter2".repeat(6))
}

pub fn code(output: &Output) -> i32 {
    output.status.code().unwrap()
}

pub fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

pub fn both(output: &Output) -> String {
    format!("{}{}", stdout(output), stderr(output))
}

/// Puts `built` at `target` as a hard link, falling back to a copy. A write
/// handle in this process can leak into a child forked by another test thread,
/// and spawning the file then fails with "Text file busy" on Linux, so on Unix
/// a child process makes the copy.
pub fn install_binary(built: &Path, target: &Path) {
    if fs::hard_link(built, target).is_ok() {
        return;
    }
    if cfg!(unix) {
        let status = Command::new("cp").arg(built).arg(target).status().unwrap();
        assert!(
            status.success(),
            "cp {} {}",
            built.display(),
            target.display()
        );
    } else {
        fs::copy(built, target).unwrap();
    }
}

/// Writes an executable `#!/bin/sh` script at `path` from a child process, for the
/// reason `install_binary` gives.
#[cfg(unix)]
pub fn write_script(path: &Path, body: &str) {
    let mut child = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(format!("#!/bin/sh\n{body}\n").as_bytes())
        .unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success(), "write {}", path.display());
}

/// A copy of the `fake-forge` binary installed under a forge CLI's name in its
/// own temp directory. Canned replies and the argv log live beside it.
pub struct FakeForge {
    dir: TempDir,
    program: PathBuf,
}

impl FakeForge {
    pub fn new(cli: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let program = dir
            .path()
            .join(format!("{cli}{}", std::env::consts::EXE_SUFFIX));
        install_binary(Path::new(env!("CARGO_BIN_EXE_fake-forge")), &program);
        FakeForge { dir, program }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Sets a canned file: `reply`, `status` or `stderr`, or `reply.N` for call N.
    pub fn set(&self, name: &str, contents: &str) {
        fs::write(self.dir.path().join(name), contents).unwrap();
    }

    /// Every call's argv, in order.
    pub fn calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.dir.path().join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

/// The `ONCEBITTEN_APPROVAL` value in the command a hook answer asks about.
pub fn approval_secret(answer: &serde_json::Value) -> String {
    let command = answer["hookSpecificOutput"]["updatedInput"]["command"]
        .as_str()
        .unwrap_or_else(|| panic!("no question in {answer}"));
    let (secret, _) = command
        .strip_prefix("export ONCEBITTEN_APPROVAL=")
        .and_then(|rest| rest.split_once("; "))
        .unwrap();
    secret.to_owned()
}

/// The folder that npx puts on `PATH` for its own run, with its shim.
pub fn npx_bin(repo: &Repo) -> PathBuf {
    let bin = repo.root.path().join("npx/node_modules/.bin");
    fs::create_dir_all(&bin).unwrap();
    let shim = format!("oncebitten{}", std::env::consts::EXE_SUFFIX);
    fs::write(bin.join(shim), "").unwrap();
    bin
}

/// The built binary's full path, as a printed command names it.
pub fn pasted_binary() -> String {
    let exe = dunce::canonicalize(env!("CARGO_BIN_EXE_oncebitten")).unwrap();
    oncebitten::hooks::pasteable(
        &exe.display().to_string(),
        oncebitten::config::Platform::current(),
    )
}
