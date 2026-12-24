//! `oncebitten proposals linter`: writes a drafted code rule as a setting of the
//! project's own linter. The person sees the diff first; the linter then runs on
//! the rule's two examples, and the file goes back when it gets one wrong.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::{bail, Context, Result};
use ast_grep_core::tree_sitter::{LanguageExt, StrDoc};
use ast_grep_core::Node;
use ast_grep_language::SupportLang;
use serde::Deserialize;
use serde_json::Value;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, TableLike};

use crate::check;
use crate::config::Inputs;
use crate::drafting;
use crate::engine::astgrep::{self, Scanner};
use crate::engine::native;
use crate::hooks;
use crate::pattern_advice::Setting;
use crate::proposals::{ProposalRow, State};
use crate::rule::{self, Check};

const PYPROJECT: &str = "pyproject.toml";
/// In the order in which each linter looks for them.
const RUFF_FILES: [&str; 3] = [".ruff.toml", "ruff.toml", PYPROJECT];
const ESLINT_FILES: [&str; 6] = [
    "eslint.config.js",
    "eslint.config.mjs",
    "eslint.config.cjs",
    "eslint.config.ts",
    "eslint.config.mts",
    "eslint.config.cts",
];
/// Calls whose arguments are the entries of a flat config.
const ESLINT_CALLS: [&str; 2] = ["defineConfig", "tseslint.config"];
const TIDY_IMPORTS: &str = "flake8-tidy-imports";
const BANNED_API: &str = "banned-api";
/// How many files lend their settings to the examples before the linter counts as silent.
const TRIED_FILES: usize = 3;
/// Rule folders written before examples ended in `.txt` hold code that a linter reads.
const RULES: &str = ".oncebitten/";
/// The code ruff gives a text that is not Python.
const RUFF_SYNTAX: &str = "invalid-syntax";
const SHOWN_PLACES: usize = 5;
const ERROR_LINES: usize = 5;
/// The exit code of a shell command that Ctrl-C stopped.
const INTERRUPTED: i32 = 130;

/// The edit under test, which Ctrl-C takes back.
static UNDER_TEST: Mutex<Option<Tested>> = Mutex::new(None);

struct Tested {
    path: PathBuf,
    file: String,
    before: String,
    after: String,
}

/// What can be done with a rule's linter setting here.
#[derive(Debug)]
pub enum Plan {
    Write(Box<Edit>),
    Paste(Paste),
}

/// A setting that the person adds by hand, and why.
#[derive(Debug)]
pub struct Paste {
    why: String,
    file: String,
    setting: String,
}

/// One change to a linter's configuration file, not yet made.
#[derive(Debug)]
pub struct Edit {
    id: String,
    proposal: String,
    state: State,
    /// The directory of the oncebitten rule.
    pub dir: PathBuf,
    repo: PathBuf,
    tool: &'static str,
    program: PathBuf,
    /// The configuration file, from the root of the repository.
    pub file: String,
    before: String,
    after: String,
    setting: String,
    settings: Vec<Setting>,
    message: String,
    bad: String,
    fixed: String,
    examples: Vec<String>,
    diff: String,
}

/// The one shape of `check.yml` that `draft` writes for patterns.
#[derive(Deserialize)]
struct Document {
    language: String,
    rule: Value,
    files: Option<Value>,
    ignores: Option<Value>,
}

/// What the linter made of one example.
enum Reading {
    Flagged,
    Clean,
    /// Not linted, and why: a syntax error, or a file the linter skips.
    Unread(String),
}

struct Finding {
    code: String,
    message: String,
    file: String,
    line: u64,
    /// Not a finding but the reason why the file was not linted.
    unread: bool,
}

impl Paste {
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!("nothing written: {}", self.why),
            format!(
                "to add the setting yourself, put this in {}, merged with what is there:",
                self.file
            ),
        ];
        lines.extend(self.setting.lines().map(|line| format!("  {line}")));
        lines
    }
}

/// The setting for the rule of `row`, as an edit where the configuration has a
/// shape that is safe to edit. It runs no linter and writes nothing.
pub fn plan(inputs: &Inputs, row: &ProposalRow) -> Result<Plan> {
    let dir = row
        .dir
        .clone()
        .context("the proposal names no rule directory")?;
    let rule = rule::load_rule(&dir)?;
    let Check::AstGrep { file: check } = &rule.check else {
        bail!("only a code rule can become a linter setting");
    };
    let check = read(check)?;
    let documents: Vec<Document> = check
        .split("\n---\n")
        .map(|text| ast_grep_config::from_str(text).context("reading check.yml"))
        .collect::<Result<_>>()?;
    let first = documents.first().context("check.yml is empty")?;
    let repo = PathBuf::from(&row.repo);
    let (bad, fixed) = (example(&dir, "bad")?, example(&dir, "fixed")?);
    let known = patterns(&first.rule).and_then(|patterns| {
        drafting::linter_settings(inputs, &repo, &first.language, &patterns, [&bad, &fixed])
    });
    let Some((settings, import)) = known else {
        bail!("oncebitten knows no ruff or ESLint setting that covers this rule");
    };
    let message = rule
        .description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let tool = settings[0].tool();
    let file = config_file(&repo, tool);
    let before = match &file {
        Some(file) => read(&repo.join(file))?,
        None => String::new(),
    };
    let setting = match tool {
        "ruff" => edit_ruff(
            file.as_deref().unwrap_or(PYPROJECT),
            "",
            &settings,
            &message,
        )
        .map_err(anyhow::Error::msg)?,
        _ => eslint_block(&rule.id, &settings, &message, '"'),
    };
    let paste = |why: String| {
        Ok(Plan::Paste(Paste {
            why,
            file: file.clone().unwrap_or(match tool {
                "ruff" => PYPROJECT.to_owned(),
                _ => "your ESLint configuration".to_owned(),
            }),
            setting: setting.clone(),
        }))
    };
    let Some(file) = file.clone() else {
        return paste(format!(
            "this repository's root has no {tool} configuration that oncebitten can edit"
        ));
    };
    if first.files.is_some() || first.ignores.is_some() {
        return paste("the rule looks only in some paths, and the setting looks everywhere".into());
    }
    let edited = match tool {
        "ruff" => edit_ruff(&file, &before, &settings, &message),
        _ => edit_eslint(&file, &before, &rule.id, &settings, &message),
    };
    let after = match edited {
        Ok(after) => after,
        Err(why) => return paste(why),
    };
    if after == before {
        bail!("{file} already selects {}", settings[0].rule());
    }
    // The project's own version first: it is the one that reads this configuration.
    let program = native::find_in_project(tool, &repo);
    let program = match program.or_else(|_| native::find_program(tool, &repo)) {
        Ok(program) => program,
        Err(why) => return paste(format!("{tool} cannot run to test it: {why}")),
    };
    let with_import = |text: &str| format!("{import}{text}");
    Ok(Plan::Write(Box::new(Edit {
        proposal: row.cluster.clone(),
        state: row.state,
        diff: diff(&before, &after)?,
        examples: example_paths(inputs, &repo, &first.language, &check)?,
        bad: with_import(&bad),
        fixed: with_import(&fixed),
        id: rule.id.clone(),
        dir,
        repo,
        tool,
        program,
        file,
        before,
        after,
        setting,
        settings,
        message,
    })))
}

impl Edit {
    /// The question a person answers before anything is written.
    pub fn shown(&self) -> String {
        let reach: String = self
            .settings
            .iter()
            .filter_map(Setting::reach)
            .map(|reach| format!("{reach}\n"))
            .collect();
        format!(
            "Write this rule into your {} configuration?\n{}: {}\n{reach}change to {}:\n{}\n\
             then {} runs on the bad and the fixed example, and {} goes back to what it was if \
             that fails",
            self.tool, self.id, self.message, self.file, self.diff, self.tool, self.file
        )
    }

    /// Writes the change, tests it and says what came of it.
    pub fn apply(&self) -> Result<Vec<String>> {
        let path = self.repo.join(&self.file);
        if read(&path)? != self.before {
            bail!(
                "{} changed since you were asked; nothing written",
                self.file
            );
        }
        for example in &self.examples {
            // Before the edit, so that a linter that cannot run costs nothing.
            if let Reading::Flagged = self.reads(example, &self.bad)? {
                return Ok(vec![format!(
                    "nothing written: {} already finds your bad example (tried as {example})",
                    self.tool
                )]);
            }
            if let Some(rule) = self.options_set(example)? {
                let why = format!(
                    "{} already has options for {rule}, and a second entry would replace them; \
                     add this one to that list",
                    self.tool
                );
                return Ok(self.paste(why).lines());
            }
        }
        ctrlc::set_handler(stop).context("cannot listen for Ctrl-C; nothing written")?;
        {
            let mut under_test = under_test();
            write(&path, &self.after)?;
            *under_test = Some(Tested {
                path: path.clone(),
                file: self.file.clone(),
                before: self.before.clone(),
                after: self.after.clone(),
            });
        }
        let tested = self.tested();
        // Held to the end of the match, so Ctrl-C waits for a file that goes back anyway.
        let mut under_test = under_test();
        *under_test = None;
        let example = match tested {
            Ok(example) => example,
            Err(why) => {
                if read(&path)? != self.after {
                    bail!(
                        "{why:#}; {} changed during the test, so it keeps the setting: take it \
                         out by hand",
                        self.file
                    );
                }
                write(&path, &self.before)?;
                let why = format!("{why:#}; {} is what it was", self.file);
                return Ok(self.paste(why).lines());
            }
        };
        drop(under_test);
        let mut lines = vec![format!(
            "wrote {}: {} finds your bad example and leaves the fixed one alone (tried as {example})",
            self.file, self.tool
        )];
        lines.extend(self.places());
        lines.extend(self.worth());
        Ok(lines)
    }

    /// The file whose settings found the bad example and not the fixed one.
    fn tested(&self) -> Result<&str> {
        let mut unread = String::new();
        for example in &self.examples {
            match self.reads(example, &self.bad)? {
                Reading::Flagged => {}
                Reading::Clean => continue,
                Reading::Unread(why) => {
                    unread = format!("; it could not read {example}: {why}");
                    continue;
                }
            }
            return match self.reads(example, &self.fixed)? {
                Reading::Flagged => bail!("{} also flags your fixed example", self.tool),
                Reading::Unread(why) => {
                    bail!("{} could not read your fixed example: {why}", self.tool)
                }
                Reading::Clean => Ok(example),
            };
        }
        bail!(
            "with the setting, {} did not find your bad example (tried as {}){unread}",
            self.tool,
            self.examples.join(", ")
        )
    }

    /// What the setting finds in the repository today.
    fn places(&self) -> Vec<String> {
        let all = match self.tool {
            "ruff" => self.run(
                &[
                    "check",
                    "--no-fix",
                    "--no-cache",
                    "--output-format",
                    "json",
                    ".",
                ],
                None,
            ),
            _ => self.run(&["--format", "json", "."], None),
        };
        let found = match all {
            Ok(all) => all,
            Err(why) => return vec![format!("already here: not counted, {why:#}")],
        };
        if found.is_empty() && self.reads_no_code() {
            return vec![format!(
                "already here: not counted, {} reads no Python file here",
                self.tool
            )];
        }
        let found = found.iter().filter(|found| self.ours(found));
        // An old rule folder's bad example is no place of the project's.
        let (own, found): (Vec<&Finding>, Vec<&Finding>) =
            found.partition(|found| found.file.starts_with(RULES));
        let own = (!own.is_empty()).then(|| {
            format!(
                "{} also flags the rule's own example, {}: tell it to skip .oncebitten/",
                self.tool, own[0].file
            )
        });
        if found.is_empty() {
            let mut lines = vec![format!("already here: {} flags no place", self.tool)];
            lines.extend(own);
            return lines;
        }
        let mut files: Vec<&str> = found.iter().map(|found| found.file.as_str()).collect();
        files.sort_unstable();
        files.dedup();
        let count = |number: usize, noun: &str| match number {
            1 => format!("1 {noun}"),
            _ => format!("{number} {noun}s"),
        };
        let mut lines = vec![format!(
            "already here: {} flags {} in {}, and fails until they are fixed or excused",
            self.tool,
            count(found.len(), "place"),
            count(files.len(), "file")
        )];
        let shown = found.iter().take(SHOWN_PLACES);
        lines.extend(shown.map(|found| format!("  {}:{}", found.file, found.line)));
        if found.len() > SHOWN_PLACES {
            lines.push(format!("  and {} more", found.len() - SHOWN_PLACES));
        }
        lines.extend(own);
        lines
    }

    /// What the oncebitten rule is still good for beside the setting.
    fn worth(&self) -> Vec<String> {
        let state = match self.state {
            State::Waiting => "still waits",
            State::Accepted => "is still on",
            _ => return Vec::new(),
        };
        let mut lines = vec![
            format!("the oncebitten rule {} {state}", self.id),
            "  it adds: the agent hears of the mistake right after the edit (not in Cursor or \
             opencode), and places that were there before do not stop a push"
                .to_owned(),
            format!(
                "  it does not add: a mistake that {} misses; where {} runs in CI or a hook, the \
                 setting is enough",
                self.tool, self.tool
            ),
        ];
        if self.state == State::Waiting {
            let name = hooks::command_name();
            lines.push(format!(
                "  to have both: {name} proposals accept {}",
                self.proposal
            ));
            lines.push(format!(
                "  to keep only the setting: {name} proposals reject {} --reason \"{} covers it\"",
                self.proposal, self.tool
            ));
        }
        lines
    }

    fn paste(&self, why: String) -> Paste {
        Paste {
            why,
            file: self.file.clone(),
            setting: self.setting.clone(),
        }
    }

    /// Whether the linter has no code to lint; ruff then prints the same as for clean files
    /// and lists only its own configuration.
    fn reads_no_code(&self) -> bool {
        let args: &[&str] = match self.tool {
            "ruff" => &["check", "--show-files", "."],
            // ESLint fails by itself when it finds no file.
            _ => return false,
        };
        self.output(args, None)
            .is_ok_and(|files| files.lines().all(|file| file.ends_with(".toml")))
    }

    /// What the linter says of this setting for `text`, read as the file `example`.
    fn reads(&self, example: &str, text: &str) -> Result<Reading> {
        let found = match self.tool {
            "ruff" => self.run(
                &[
                    "check",
                    "--no-fix",
                    "--no-cache",
                    "--output-format",
                    "json",
                    "--stdin-filename",
                    example,
                    "-",
                ],
                Some(text),
            ),
            _ => self.run(
                &["--format", "json", "--stdin", "--stdin-filename", example],
                Some(text),
            ),
        };
        let found = found?;
        if found.iter().any(|found| self.ours(found)) {
            return Ok(Reading::Flagged);
        }
        Ok(match found.iter().find(|found| found.unread) {
            Some(found) => {
                // ESLint adds advice on its own flags after the reason.
                let why = found.message.split(". ").next().unwrap_or_default();
                Reading::Unread(why.to_owned())
            }
            None => Reading::Clean,
        })
    }

    /// The ESLint rule that already has options where `example` is.
    fn options_set(&self, example: &str) -> Result<Option<&'static str>> {
        if self.tool == "ruff" {
            return Ok(None);
        }
        let output = self.output(&["--print-config", example], None)?;
        // A file that ESLint ignores prints `undefined`.
        let config: Value = serde_json::from_str(&output).unwrap_or_default();
        Ok(self.settings.iter().find_map(|setting| {
            let Setting::EslintRestricted { rule, .. } = setting else {
                return None;
            };
            let options = config["rules"][rule].as_array()?;
            (options.len() > 1).then_some(*rule)
        }))
    }

    /// Whether `found` comes from the setting this edit writes.
    fn ours(&self, found: &Finding) -> bool {
        self.settings.iter().any(|setting| match setting {
            Setting::RuffRule(code) | Setting::EslintRule(code) => found.code == *code,
            Setting::RuffBanned(name) => {
                found.code == "TID251" && found.message.contains(&format!("`{name}`"))
            }
            Setting::EslintRestricted { rule, .. } => {
                found.code == *rule && found.message.contains(&self.message)
            }
        })
    }

    fn run(&self, args: &[&str], stdin: Option<&str>) -> Result<Vec<Finding>> {
        let output = self.output(args, stdin)?;
        let files: Value = serde_json::from_str(&output)
            .with_context(|| format!("{} printed no JSON", self.tool))?;
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let root = dunce::canonicalize(&self.repo).unwrap_or_else(|_| self.repo.clone());
        let named = |value: &Value| {
            let path = PathBuf::from(text(value));
            let short = path.strip_prefix(&root).or(path.strip_prefix(&self.repo));
            astgrep::slashed(&short.unwrap_or(&path).to_string_lossy())
        };
        let files = files.as_array().cloned().unwrap_or_default();
        Ok(files
            .iter()
            .flat_map(|entry| match self.tool {
                "ruff" => vec![Finding {
                    code: text(&entry["code"]),
                    message: text(&entry["message"]),
                    file: named(&entry["filename"]),
                    line: entry["location"]["row"].as_u64().unwrap_or(0),
                    // Older versions give a syntax error no code.
                    unread: matches!(entry["code"].as_str(), None | Some(RUFF_SYNTAX)),
                }],
                _ => {
                    let messages = entry["messages"].as_array().cloned().unwrap_or_default();
                    let finding = |message: &Value| Finding {
                        code: text(&message["ruleId"]),
                        message: text(&message["message"]),
                        file: named(&entry["filePath"]),
                        line: message["line"].as_u64().unwrap_or(0),
                        // Only a syntax error and an ignored file have this key.
                        unread: !message["fatal"].is_null(),
                    };
                    messages.iter().map(finding).collect()
                }
            })
            .collect())
    }

    /// The linter's stdout. Exit code 1 means findings; any other failure is an error.
    fn output(&self, args: &[&str], stdin: Option<&str>) -> Result<String> {
        let cannot = || format!("{} cannot run", self.tool);
        let mut child = Command::new(&self.program)
            .args(args)
            .current_dir(&self.repo)
            // Else typescript-eslint lints the file on disk in place of the text on stdin.
            .env("TSESTREE_SINGLE_RUN", "false")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(cannot)?;
        let mut input = child.stdin.take().context("the child has a stdin")?;
        // A linter that exits without reading breaks the pipe; its exit code says why.
        let _ = input.write_all(stdin.unwrap_or_default().as_bytes());
        drop(input);
        let output = child.wait_with_output().with_context(cannot)?;
        if !matches!(output.status.code(), Some(0 | 1)) {
            let errors = String::from_utf8_lossy(&output.stderr);
            let errors = errors.lines().filter(|line| !line.trim().is_empty());
            let errors: Vec<&str> = errors.take(ERROR_LINES).collect();
            bail!("{} failed: {}", self.tool, errors.join("\n  "));
        }
        String::from_utf8(output.stdout).with_context(|| format!("{} output", self.tool))
    }
}

/// `text` of the ruff configuration `file` with `settings` added, comments and
/// layout kept. The error says why it needs a person.
pub fn edit_ruff(
    file: &str,
    text: &str,
    settings: &[Setting],
    message: &str,
) -> Result<String, String> {
    if text.contains('\r') {
        return Err(format!("{file} has Windows line ends"));
    }
    let mut document: DocumentMut = text
        .parse()
        .map_err(|why| format!("{file} is not valid TOML: {why}"))?;
    let odd = || format!("{file} has a shape that oncebitten does not edit");
    let mut base: &mut dyn TableLike = document.as_table_mut();
    if file == PYPROJECT {
        for key in ["tool", "ruff"] {
            base = below(base, key).ok_or_else(odd)?;
        }
    }
    let bans = settings
        .iter()
        .any(|setting| matches!(setting, Setting::RuffBanned(_)));
    if bans && base.contains_key(TIDY_IMPORTS) {
        return Err(format!(
            "{file} has {TIDY_IMPORTS} outside of `lint`, where ruff no longer wants it"
        ));
    }
    let banned = base
        .get("lint")
        .and_then(|lint| lint.get(TIDY_IMPORTS)?.get(BANNED_API));
    if bans && base.contains_key("extend") && banned.is_none() {
        return Err(format!(
            "{file} extends another file, whose bans this one would replace"
        ));
    }
    let mut chosen = codes(base);
    let lint = below(base, "lint").ok_or_else(odd)?;
    chosen.extend(codes(lint));
    for setting in settings {
        let code = setting.rule();
        let on = |chosen: &String| chosen == "ALL" || code.starts_with(chosen.as_str());
        if !chosen.iter().any(on) {
            let list = lint
                .entry("extend-select")
                .or_insert_with(|| Item::Value(Array::new().into()));
            push(list.as_array_mut().ok_or_else(odd)?, code);
            chosen.push(code.to_owned());
        }
        let Setting::RuffBanned(name) = setting else {
            continue;
        };
        let tidy = below(lint, TIDY_IMPORTS).ok_or_else(odd)?;
        let banned = below(tidy, BANNED_API).ok_or_else(odd)?;
        if banned.contains_key(name) {
            return Err(format!("{file} already bans {name}"));
        }
        let mut entry = InlineTable::new();
        entry.insert("msg", message.into());
        banned.insert(name, Item::Value(entry.into()));
    }
    Ok(document.to_string())
}

/// The table `key` in `table`, made when it is missing; `None` when it is no table.
fn below<'a>(table: &'a mut dyn TableLike, key: &str) -> Option<&'a mut dyn TableLike> {
    let made = || {
        let mut made = Table::new();
        // No header for a table that holds only other tables.
        made.set_implicit(true);
        Item::Table(made)
    };
    table.entry(key).or_insert_with(made).as_table_like_mut()
}

/// The rules that a ruff table selects.
fn codes(table: &dyn TableLike) -> Vec<String> {
    let lists = ["select", "extend-select"].into_iter();
    let lists = lists.filter_map(|key| table.get(key)?.as_array());
    let codes = lists.flat_map(|list| list.iter().filter_map(|code| code.as_str()));
    codes.map(str::to_owned).collect()
}

/// Adds `code` on a line of its own when the list has one entry per line.
fn push(list: &mut Array, code: &str) {
    let trailing = list.trailing().as_str().unwrap_or_default().to_owned();
    if !(list.trailing_comma() && trailing.contains('\n')) {
        list.push(code);
        return;
    }
    let first = list
        .get(0)
        .and_then(|value| value.decor().prefix()?.as_str());
    let indent = first.and_then(|prefix| prefix.rsplit('\n').next());
    let indent = indent.unwrap_or("    ").to_owned();
    let value = toml_edit::Value::from(code);
    list.push_formatted(value.decorated(format!("{}\n{indent}", trailing.trim_end()), ""));
    list.set_trailing("\n");
}

/// `text` of the flat config `file` with an entry for `settings` at the end of
/// the exported list. The error says why it needs a person.
pub fn edit_eslint(
    file: &str,
    text: &str,
    id: &str,
    settings: &[Setting],
    message: &str,
) -> Result<String, String> {
    if text.contains('\r') {
        return Err(format!("{file} has Windows line ends"));
    }
    for setting in settings {
        let rule = setting.rule();
        if text.contains(rule) {
            return Err(format!(
                "{file} already names {rule}, and a second entry would replace its options; add \
                 this one to that list"
            ));
        }
    }
    let odd = || {
        format!("{file} does not export a plain list, `defineConfig(…)` or `tseslint.config(…)`")
    };
    let language = match file.ends_with("ts") {
        true => SupportLang::TypeScript,
        false => SupportLang::JavaScript,
    };
    let source = language.ast_grep(text);
    let list = exported_list(&source.root()).ok_or_else(odd)?;
    let last = entries(&list).pop().ok_or_else(odd)?;
    let (start, end, close) = (list.range().start, last.range().end, list.range().end - 1);
    let comma = list
        .children()
        .any(|child| child.kind() == "," && child.range().start >= end);
    let own_lines = text[start..last.range().start].contains('\n');
    let indent_at = |at: usize| {
        let line = &text[text[..at].rfind('\n').map_or(0, |at| at + 1)..];
        line[..line.len() - line.trim_start_matches([' ', '\t']).len()].to_owned()
    };
    let indent = match own_lines {
        true => indent_at(last.range().start),
        false => format!("{}  ", indent_at(start)),
    };
    // Quotes as the file has them, so that a formatter has less to say.
    let quote = match text.matches('\'').count() > text.matches('"').count() {
        true => '\'',
        false => '"',
    };
    let block: String = eslint_block(id, settings, message, quote)
        .lines()
        .map(|line| format!("\n{indent}{line}"))
        .collect();
    let kept = text[end..close].trim_end();
    Ok(format!(
        "{}{}{kept}{block}\n{}{}",
        &text[..end],
        if comma { "" } else { "," },
        indent_at(match own_lines {
            true => close,
            false => start,
        }),
        &text[close..]
    ))
}

/// The list of entries that a flat config exports, when it is written in place.
fn exported_list<'a>(
    root: &Node<'a, StrDoc<SupportLang>>,
) -> Option<Node<'a, StrDoc<SupportLang>>> {
    if root.dfs().any(|node| node.is_error() || node.is_missing()) {
        return None;
    }
    let mut exported = root.children().filter_map(|statement| {
        if statement.kind() == "export_statement" {
            return statement.field("value");
        }
        let assigned = statement.child(0)?;
        (assigned.field("left")?.text() == "module.exports").then(|| assigned.field("right"))?
    });
    let value = exported.next()?;
    if value.kind() == "array" {
        return Some(value);
    }
    let called = value.field("function")?.text().into_owned();
    if !ESLINT_CALLS.contains(&called.as_str()) {
        return None;
    }
    let arguments = value.field("arguments")?;
    match &entries(&arguments)[..] {
        [only] if only.kind() == "array" => Some(only.clone()),
        _ => Some(arguments),
    }
}

fn entries<'a>(list: &Node<'a, StrDoc<SupportLang>>) -> Vec<Node<'a, StrDoc<SupportLang>>> {
    list.children()
        .filter(|child| child.is_named() && child.kind() != "comment")
        .collect()
}

/// The flat config entry for `settings`, which share one linter.
fn eslint_block(id: &str, settings: &[Setting], message: &str, quote: char) -> String {
    let mut rules: Vec<(&str, String)> = Vec::new();
    for setting in settings {
        let mut options = String::new();
        if let Setting::EslintRestricted { option, .. } = setting {
            let message = Value::from(message);
            let pairs = option.iter().map(|(key, value)| (*key, value));
            let pairs = pairs.chain([("message", &message)]);
            let pairs: Vec<String> = pairs
                .map(|(key, value)| format!("{key}: {}", script(value, quote)))
                .collect();
            options = format!(", {{ {} }}", pairs.join(", "));
        }
        match rules.iter_mut().find(|(rule, _)| *rule == setting.rule()) {
            Some((_, known)) => known.push_str(&options),
            None => rules.push((setting.rule(), options)),
        }
    }
    let mut lines = vec![
        format!("// From the oncebitten rule {id}."),
        "{".to_owned(),
        "  rules: {".to_owned(),
    ];
    lines.extend(rules.iter().map(|(rule, options)| {
        format!("    {quote}{rule}{quote}: [{quote}error{quote}{options}],")
    }));
    lines.extend(["  },".to_owned(), "},".to_owned()]);
    lines.join("\n")
}

/// `value` as JavaScript, with `quote` around each string that allows it.
fn script(value: &Value, quote: char) -> String {
    match value {
        Value::Array(values) => {
            let values: Vec<String> = values.iter().map(|value| script(value, quote)).collect();
            format!("[{}]", values.join(", "))
        }
        Value::String(text) if quote == '\'' && !text.contains(['\'', '"', '\\']) => {
            let quoted = value.to_string();
            format!("'{}'", &quoted[1..quoted.len() - 1])
        }
        _ => value.to_string(),
    }
}

fn config_file(repo: &Path, tool: &str) -> Option<String> {
    let files: &[&str] = match tool {
        "ruff" => &RUFF_FILES,
        _ => &ESLINT_FILES,
    };
    let configures = |file: &&&str| match **file {
        PYPROJECT => std::fs::read_to_string(repo.join(PYPROJECT))
            .ok()
            .and_then(|text| text.parse::<DocumentMut>().ok())
            .is_some_and(|text| text.get("tool").and_then(|tool| tool.get("ruff")).is_some()),
        file => repo.join(file).is_file(),
    };
    files.iter().find(configures).map(|file| (*file).to_owned())
}

/// The patterns of a rule made of nothing else.
fn patterns(rule: &Value) -> Option<Vec<String>> {
    let only = |value: &Value| {
        let fields = value.as_object().filter(|fields| fields.len() == 1)?;
        fields.get("pattern")?.as_str().map(str::to_owned)
    };
    if let Some(pattern) = only(rule) {
        return Some(vec![pattern]);
    }
    let fields = rule.as_object().filter(|fields| fields.len() == 1)?;
    fields.get("any")?.as_array()?.iter().map(only).collect()
}

/// Tracked files whose settings the examples borrow: first those where the rule
/// already finds something, then any other of the language.
fn example_paths(inputs: &Inputs, repo: &Path, language: &str, check: &str) -> Result<Vec<String>> {
    let scanner = Scanner::new(check, "check.yml").map_err(anyhow::Error::msg)?;
    let wanted: SupportLang = language
        .parse()
        .map_err(|_| anyhow::anyhow!("unknown language {language}"))?;
    let mut files = check::git_names(inputs, repo, &["ls-files", "-z"])?;
    files.retain(|file| {
        <SupportLang as ast_grep_core::Language>::from_path(file) == Some(wanted)
            && !ESLINT_FILES.contains(&file.as_str())
            && !file.starts_with(RULES)
    });
    let hit = |file: &String| {
        std::fs::read_to_string(repo.join(file))
            .is_ok_and(|text| !scanner.scan(file, &text).is_empty())
    };
    files.sort_by_cached_key(|file| !hit(file));
    files.truncate(TRIED_FILES);
    if files.is_empty() {
        files.push(format!("example.{}", drafting::extension(language)?));
    }
    Ok(files)
}

/// The changed lines, as `git diff` shows them.
fn diff(before: &str, after: &str) -> Result<String> {
    let scratch = tempfile::tempdir().context("cannot create a scratch directory")?;
    for (name, text) in [("a", before), ("b", after)] {
        write(&scratch.path().join(name), text)?;
    }
    let output = Command::new("git")
        .args([
            "diff",
            "--no-index",
            "--no-color",
            "--no-ext-diff",
            "a",
            "b",
        ])
        .current_dir(scratch.path())
        .output()
        .context("running git diff")?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let hunks = text.lines().skip_while(|line| !line.starts_with("@@"));
    let hunks: Vec<&str> = hunks.collect();
    if hunks.is_empty() {
        bail!("git diff shows no change");
    }
    Ok(hunks.join("\n"))
}

fn example(dir: &Path, stem: &str) -> Result<String> {
    read(&rule::fixture(dir, stem)?)
}

fn under_test() -> MutexGuard<'static, Option<Tested>> {
    UNDER_TEST.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ctrl-C, a closed terminal or a plain `kill`.
fn stop() {
    if let Some(edit) = under_test().take() {
        let file = &edit.file;
        let ours = read(&edit.path).is_ok_and(|text| text == edit.after);
        match ours && write(&edit.path, &edit.before).is_ok() {
            true => eprintln!("stopped: {file} is what it was"),
            false => eprintln!("stopped: look at {file}, it may keep the setting"),
        }
    }
    std::process::exit(INTERRUPTED);
}

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}
