use oncebitten::linter_setting::{edit_eslint, edit_ruff};
use oncebitten::pattern_advice::{setting, Import, Setting};

const MESSAGE: &str = "Never use time.time, use time.monotonic";

fn banned() -> Setting {
    setting("python", "time.time()", Some(&Import::Module)).unwrap()
}

fn restricted() -> Setting {
    setting("javascript", "process.exit($$$A)", None).unwrap()
}

fn ruff(file: &str, text: &str) -> Result<String, String> {
    edit_ruff(file, text, &[banned()], MESSAGE)
}

fn eslint(text: &str) -> Result<String, String> {
    edit_eslint(
        "eslint.config.js",
        text,
        "no-exit",
        &[restricted()],
        "Throw instead",
    )
}

#[test]
fn a_ruff_ban_joins_pyproject_and_keeps_its_comments() {
    let before = "\
[project]
name = \"x\"

[tool.ruff.lint]
select = [
    \"B\",  # flake8-bugbear
    \"E\",
]

[tool.ruff.lint.isort]
force-single-line = true
";
    let after = ruff("pyproject.toml", before).unwrap();
    assert_eq!(
        after,
        "\
[project]
name = \"x\"

[tool.ruff.lint]
select = [
    \"B\",  # flake8-bugbear
    \"E\",
]
extend-select = [\"TID251\"]

[tool.ruff.lint.isort]
force-single-line = true

[tool.ruff.lint.flake8-tidy-imports.banned-api]
\"time.time\" = { msg = \"Never use time.time, use time.monotonic\" }
"
    );
}

#[test]
fn a_ruff_rule_is_selected_once() {
    for (list, added) in [
        ("select = [\"TID\"]", false),
        ("select = [\"ALL\"]", false),
        ("extend-select = [\"TID251\"]", false),
        ("select = [\"E\"]", true),
    ] {
        let after = ruff("ruff.toml", &format!("[lint]\n{list}\n")).unwrap();
        assert_eq!(
            after.contains("[\"TID251\"]"),
            added || list.contains("251")
        );
        assert_eq!(
            after.matches("extend-select").count(),
            usize::from(added || list.contains("extend"))
        );
    }
    let several = "[lint]\nextend-select = [\n    \"E\", # errors\n    \"W\", # warnings\n]\n";
    let after = ruff("ruff.toml", several).unwrap();
    assert!(
        after.starts_with(
            "[lint]\nextend-select = [\n    \"E\", # errors\n    \"W\", # warnings\n    \"TID251\",\n]\n"
        ),
        "{after}"
    );
}

#[test]
fn a_ruff_file_that_needs_care_is_left_to_the_person() {
    for (text, why) in [
        ("extend = \"../ruff.toml\"\n", "extends another file"),
        ("extend = \"../ruff.toml\"\n[lint.flake8-tidy-imports]\nban-relative-imports = \"all\"\n", "extends another file"),
        (
            "[flake8-tidy-imports]\nban-relative-imports = \"all\"\n",
            "outside of `lint`",
        ),
        ("lint = 3\n", "shape"),
        ("[lint]\nextend-select = \"E\"\n", "shape"),
        (
            "[lint.flake8-tidy-imports.banned-api]\n\"time.time\".msg = \"x\"\n",
            "already bans time.time",
        ),
        ("[lint]\r\n", "Windows line ends"),
        ("[lint\n", "not valid TOML"),
    ] {
        let error = ruff("ruff.toml", text).unwrap_err();
        assert!(error.contains(why), "{text}: {error}");
    }
}

#[test]
fn an_eslint_entry_goes_to_the_end_of_the_exported_list() {
    let entry = "  // From the oncebitten rule no-exit.
  {
    rules: {
      'no-restricted-properties': ['error', { object: 'process', property: 'exit', message: 'Throw instead' }],
    },
  },
";
    for (before, after) in [
        (
            "import js from '@eslint/js';\n\nexport default [\n  js.configs.recommended, // last\n];\n",
            format!("import js from '@eslint/js';\n\nexport default [\n  js.configs.recommended, // last\n{entry}];\n"),
        ),
        (
            "export default defineConfig(\n  { files: ['*.js'] }\n);\n",
            format!("export default defineConfig(\n  {{ files: ['*.js'] }},\n{entry});\n"),
        ),
        (
            "export default defineConfig([\n  { files: ['*.js'] },\n]);\n",
            format!("export default defineConfig([\n  {{ files: ['*.js'] }},\n{entry}]);\n"),
        ),
        (
            "module.exports = [{ files: ['*.js'] }];\n",
            format!("module.exports = [{{ files: ['*.js'] }},\n{entry}];\n"),
        ),
    ] {
        assert_eq!(eslint(before).unwrap(), after);
    }
}

#[test]
fn an_eslint_file_of_another_shape_is_left_to_the_person() {
    for (text, why) in [
        (
            "export default antfu({ vue: true });\n",
            "does not export a plain list",
        ),
        (
            "const all = [{}];\nexport default all;\n",
            "does not export a plain list",
        ),
        ("export default [];\n", "does not export a plain list"),
        (
            "export default [{ rules: { 'x': 1 }];\n",
            "does not export a plain list",
        ),
        (
            "export default [{ rules: { 'no-restricted-properties': 'off' } }];\n",
            "already names no-restricted-properties",
        ),
    ] {
        let error = eslint(text).unwrap_err();
        assert!(error.contains(why), "{text}: {error}");
    }
}

#[test]
fn each_javascript_pattern_gets_the_narrowest_rule() {
    let line = |pattern| setting("typescript", pattern, None).map(|setting| setting.to_string());
    for (pattern, wanted) in [
        (
            "import $X from 'moment'",
            r#""no-restricted-imports": ["error", {"name": "moment", "importNames": ["default"]}]"#,
        ),
        (
            "import { $$$X } from \"moment\";",
            r#""no-restricted-imports": ["error", {"name": "moment"}]"#,
        ),
        (
            "import { get } from 'lodash'",
            r#""no-restricted-imports": ["error", {"name": "lodash", "importNames": ["get"]}]"#,
        ),
        (
            "fetch($$$A)",
            r#""no-restricted-syntax": ["error", {"selector": "CallExpression[callee.name='fetch']"}]"#,
        ),
        (
            "new Date($$$)",
            r#""no-restricted-syntax": ["error", {"selector": "NewExpression[callee.name='Date']"}]"#,
        ),
        (
            "$X as any",
            r#""no-restricted-syntax": ["error", {"selector": "TSAsExpression > TSAnyKeyword"}]"#,
        ),
        (
            "console.log($$$A)",
            r#""no-restricted-properties": ["error", {"object": "console", "property": "log"}]"#,
        ),
    ] {
        let shown = line(pattern).unwrap_or_else(|| panic!("no setting for {pattern}"));
        assert!(shown.ends_with(wanted), "{pattern}: {shown}");
    }
    for pattern in [
        "import { a, b } from 'x'",
        "new Date()",
        "fetch(url)",
        "new a.B($$$)",
    ] {
        assert_eq!(line(pattern), None, "{pattern}");
    }
}

#[test]
fn an_import_ban_says_what_else_it_flags() {
    let reach = |pattern| setting("javascript", pattern, None).unwrap().reach();
    for (pattern, wanted) in [
        (
            "import { $A } from 'lodash'",
            "it flags every import and re-export from lodash, whatever it takes",
        ),
        (
            "import 'lodash'",
            "it flags every import and re-export from lodash, whatever it takes",
        ),
        (
            "import { get } from 'lodash'",
            "it flags every import and re-export of get from lodash, `import *` and lines that take more names too",
        ),
    ] {
        assert_eq!(reach(pattern).as_deref(), Some(wanted), "{pattern}");
    }
}

/// A stand-in linter: it finds `time.time()` in a text, and the places in `app.py`,
/// once `pyproject.toml` bans the name.
#[cfg(unix)]
mod with_a_linter {
    use crate::support;

    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use std::process::Output;

    use serde_json::{json, Value};
    use support::{approval_secret, both, code, npx_bin, pasted_binary, stderr, stdout, Repo};

    const PYPROJECT: &str = "[tool.ruff.lint]\nselect = [\"E\"]\n";
    const RUFF: &str = r#"#!/bin/sh
text=$(cat)
case "$*" in
*--stdin-filename*) ;;
*) text=$(cat app.py) ;;
esac
grep -q '"time.time" = ' pyproject.toml && banned=1
case "$banned$text" in
MISSES) ;;
1*time.time\(\)*) echo '[{"code":"TID251","message":"`time.time` is banned: x","filename":"app.py","location":{"row":2}},{"code":"TID251","message":"`time.time` is banned: x","filename":".oncebitten/rules/r/fixtures/bad.py","location":{"row":1}}]'; exit 1 ;;
esac
echo '[]'
"#;

    struct Project {
        repo: Repo,
        /// The stand-in goes first, before a ruff of this machine.
        path: String,
        id: String,
        draft: String,
    }

    impl Project {
        fn run(&self, env: &[(&str, &str)]) -> Output {
            let env = [&[("PATH", self.path.as_str())], env].concat();
            self.repo.run(&["proposals", "linter", &self.id], &env)
        }

        /// The hook's answer to an agent that runs the command.
        fn ask(&self) -> Value {
            let payload = json!({
                "session_id": "s",
                "cwd": self.repo.project(),
                "permission_mode": "default",
                "hook_event_name": "PreToolUse",
                "tool_name": "Bash",
                "tool_input": {"command": format!("oncebitten proposals linter {}", self.id)},
            });
            let args = ["steer", "--host", "claude"];
            let env = [("PATH", self.path.as_str())];
            let output = self.repo.run_with_stdin(&args, &env, &payload.to_string());
            serde_json::from_slice(&output.stdout).unwrap()
        }

        fn run_with_yes(&self) -> Output {
            let secret = approval_secret(&self.ask());
            self.run(&[("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", &secret)])
        }

        fn pyproject(&self) -> String {
            fs::read_to_string(self.repo.project().join("pyproject.toml")).unwrap()
        }
    }

    fn drafted(ruff: &str) -> Project {
        drafted_on(ruff, |_| String::new())
    }

    /// `first` names what comes before the usual `PATH`.
    fn drafted_on(ruff: &str, first: fn(&Repo) -> String) -> Project {
        let repo = Repo::new();
        let root = repo.project();
        fs::write(root.join("pyproject.toml"), PYPROJECT).unwrap();
        fs::write(root.join("app.py"), "import time\nstart = time.time()\n").unwrap();
        let bin = repo.root.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("ruff"), ruff).unwrap();
        fs::set_permissions(bin.join("ruff"), fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}{}:/usr/bin:/bin", first(&repo), bin.display());
        repo.git(&["add", "app.py", "pyproject.toml"]);
        let output = repo.run(
            &[
                "draft",
                "code",
                super::MESSAGE,
                "--lang",
                "python",
                "--pattern",
                "time.time()",
                "--bad",
                "start = time.time()",
                "--fixed",
                "start = time.monotonic()",
            ],
            &[("PATH", &path)],
        );
        assert_eq!(code(&output), 0, "{}", both(&output));
        let shown = stdout(&output);
        let id = shown
            .split("oncebitten proposals linter ")
            .nth(1)
            .unwrap_or_else(|| panic!("no linter line: {shown}"));
        let id = id.trim().to_owned();
        Project {
            repo,
            path,
            id,
            draft: shown,
        }
    }

    #[test]
    fn a_yes_writes_the_setting_and_says_what_it_finds() {
        let project = drafted(RUFF);
        let refused = project.run(&[("CLAUDECODE", "1")]);
        assert_eq!(code(&refused), 2, "{}", both(&refused));
        assert!(
            stderr(&refused).contains("Only a person"),
            "{}",
            both(&refused)
        );
        assert_eq!(project.pyproject(), PYPROJECT);

        let answer = project.ask();
        let question = answer["hookSpecificOutput"]["permissionDecisionReason"].to_string();
        for part in [
            "it flags every use of time.time, its import too",
            "change to pyproject.toml",
            "+extend-select = [",
            "time.time",
        ] {
            assert!(question.contains(part), "{part}: {question}");
        }
        let written = project.run_with_yes();
        assert_eq!(code(&written), 0, "{}", both(&written));
        let shown = stdout(&written);
        for part in [
            "wrote pyproject.toml: ruff finds your bad example and leaves the fixed one alone (tried as app.py)",
            "already here: ruff flags 1 place in 1 file",
            "  app.py:2",
            "also flags the rule's own example, .oncebitten/rules/r/fixtures/bad.py",
            "it adds: the agent hears of the mistake right after the edit",
            "it does not add",
        ] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        assert!(project.pyproject().contains("\"time.time\" = { msg ="));
    }

    #[test]
    fn under_npx_every_printed_command_names_this_binary() {
        let project = drafted_on(RUFF, |repo| format!("{}:", npx_bin(repo).display()));
        let (binary, id) = (pasted_binary(), &project.id);
        let refused = project.run(&[("CLAUDECODE", "1")]);
        let written = project.run_with_yes();
        for (shown, wanted) in [
            (
                &project.draft,
                format!("\n  {binary} proposals linter {id}\n"),
            ),
            (
                &stderr(&refused),
                format!("terminal: {binary} proposals linter {id}\n"),
            ),
            (
                &stdout(&written),
                format!("have both: {binary} proposals accept {id}\n"),
            ),
            (
                &stdout(&written),
                format!("the setting: {binary} proposals reject {id} --reason "),
            ),
        ] {
            assert!(shown.contains(&wanted), "{wanted}: {shown}");
        }
    }

    #[test]
    fn a_setting_that_fails_an_example_is_taken_back() {
        let blind = RUFF.replace("1*time", "2*time");
        let project = drafted(&blind);
        let output = project.run_with_yes();
        let shown = stdout(&output);
        assert!(
            shown.contains("did not find your bad example"),
            "{}",
            both(&output)
        );
        assert!(shown.contains("extend-select = [\"TID251\"]"), "{shown}");
        assert_eq!(project.pyproject(), PYPROJECT);

        let eager = RUFF.replace("1*time.time\\(\\)*)", "1*)");
        let project = drafted(&eager);
        let output = project.run_with_yes();
        assert!(
            stdout(&output).contains("also flags your fixed example"),
            "{}",
            both(&output)
        );
        assert_eq!(project.pyproject(), PYPROJECT);
    }

    #[test]
    fn a_fixed_example_that_the_linter_cannot_read_is_no_clean_one() {
        let broken = r#"'[{"code":"invalid-syntax","message":"Expected an expression","filename":"app.py","location":{"row":1}}]'; exit 1"#;
        let project = drafted(&RUFF.replace("echo '[]'\n", &format!("echo {broken}\n")));
        let output = project.run_with_yes();
        let shown = stdout(&output);
        let why = "ruff could not read your fixed example: Expected an expression";
        assert!(shown.contains(why), "{}", both(&output));
        assert_eq!(project.pyproject(), PYPROJECT);
    }

    #[test]
    fn a_file_that_changes_during_the_test_is_kept_and_named() {
        let edits = "case \"$*\" in *--stdin-filename*) grep -q banned-api pyproject.toml && echo '# mine' >>pyproject.toml ;; esac\n";
        let blind = RUFF.replace("1*time", "2*time");
        let project = drafted(&blind.replacen("#!/bin/sh\n", &format!("#!/bin/sh\n{edits}"), 1));
        let output = project.run_with_yes();
        let why = "pyproject.toml changed during the test, so it keeps the setting";
        assert_eq!(code(&output), 2, "{}", both(&output));
        assert!(stderr(&output).contains(why), "{}", both(&output));
        assert!(project.pyproject().contains("# mine"));
    }

    #[test]
    fn ctrl_c_during_the_test_puts_the_file_back() {
        let interrupts =
            "banned=1 && kill -INT $PPID && while kill -0 $PPID 2>/dev/null; do :; done";
        let project = drafted(&RUFF.replace("banned=1", interrupts));
        let output = project.run_with_yes();
        assert_eq!(project.pyproject(), PYPROJECT, "{}", both(&output));
        assert_eq!(code(&output), 130, "{}", both(&output));
        let said = "stopped: pyproject.toml is what it was";
        assert!(stderr(&output).contains(said), "{}", both(&output));
    }

    #[test]
    fn a_linter_that_reads_no_file_has_counted_nothing() {
        for (listed, line) in [
            (
                "",
                "already here: not counted, ruff reads no Python file here",
            ),
            // Ruff lists its own configuration too.
            (
                "echo /x/pyproject.toml",
                "already here: not counted, ruff reads no Python file here",
            ),
            (
                "echo /x/pyproject.toml; echo /x/app.py",
                "already here: ruff flags no place",
            ),
        ] {
            let quiet = format!(
                "case \"$*\" in\n*--show-files*) {listed}\nexit 0 ;;\n*--stdin-filename*) ;;\n*) echo '[]'; exit 0 ;;\nesac\n"
            );
            let project = drafted(&RUFF.replacen("#!/bin/sh\n", &format!("#!/bin/sh\n{quiet}"), 1));
            let output = project.run_with_yes();
            assert!(stdout(&output).contains(line), "{line}: {}", both(&output));
        }
    }

    #[test]
    fn a_linter_that_cannot_run_costs_nothing() {
        let project = drafted("#!/bin/sh\necho 'bad config' >&2\nexit 2\n");
        let output = project.run_with_yes();
        assert_eq!(code(&output), 2, "{}", both(&output));
        assert!(stderr(&output).contains("bad config"), "{}", both(&output));
        assert_eq!(project.pyproject(), PYPROJECT);
    }

    #[test]
    fn the_projects_own_linter_goes_before_another_version() {
        let project = drafted("#!/bin/sh\necho 'an old version' >&2\nexit 2\n");
        let own = project.repo.project().join(".venv/bin");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("ruff"), RUFF).unwrap();
        fs::set_permissions(own.join("ruff"), fs::Permissions::from_mode(0o755)).unwrap();
        let output = project.run_with_yes();
        assert!(
            stdout(&output).contains("wrote pyproject.toml"),
            "{}",
            both(&output)
        );
    }

    #[test]
    fn a_missing_linter_gets_the_snippet_to_paste() {
        let project = drafted(RUFF);
        let output = project.run(&[("PATH", "/usr/bin:/bin")]);
        let shown = stdout(&output);
        assert_eq!(code(&output), 0, "{}", both(&output));
        assert!(
            shown.contains("nothing written: ruff cannot run"),
            "{shown}"
        );
        assert!(shown.contains("banned-api"), "{shown}");
    }
}
