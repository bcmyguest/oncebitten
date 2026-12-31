//! Other spellings of a command: what `oncebitten draft command` tries a new
//! rule against, and the regex that covers the ones it misses.

use regex::Regex;

use crate::named;
use crate::shell;
use crate::triage::draft::{before_tool, command_head};

/// The label of a command run by its whole path.
const A_PATH: &str = "a path";
/// Program options that take the next word as their value, per program.
const VALUE_OPTIONS: &[(&str, &str)] = &[
    ("aws", "--profile|--region|--output|--endpoint-url"),
    ("bundle", "-r|--gemfile|--retry"),
    ("docker", "-c|-H|-l|--context|--config|--host|--log-level|--tlscacert|--tlscert|--tlskey"),
    ("gh", "-R|--repo"),
    ("git", "-C|-c|--git-dir|--work-tree|--namespace|--config-env"),
    ("hatch", "-e|-p|--cache-dir|--config|--data-dir|--env|--project"),
    ("helm", "-n|--namespace|--kube-context|--kubeconfig"),
    ("kubectl", "-n|-s|-l|--namespace|--selector|--context|--cluster|--user|--kubeconfig|--server|--token|--as"),
    ("make", "-C|-f|-I|-o|-W|--directory|--file"),
    ("mise", "-C|-E|-c|-j|--allow-env|--allow-net|--allow-read|--allow-write|--cd|--command|--env|--jobs"),
    ("npm", "-C|-w|--prefix|--workspace|--registry|--loglevel|--cache|--userconfig"),
    ("npx", "-p|-w|--package|--workspace|--registry|--prefix"),
    ("pdm", "-c|-k|-p|--config|--env|--env-file|--project|--skip|--venv|--working-dir"),
    ("pip", "--python|--log|--proxy|--timeout|--retries|--cache-dir|--cert|--client-cert|--trusted-host"),
    ("pipenv", "--pypi-mirror|--python"),
    ("pixi", "-e|-m|-p|-s|-w|--auth-file|--concurrent-downloads|--concurrent-solves|--config-file|--environment|--manifest-path|--pinning-strategy|--platform|--pypi-keyring-provider|--script|--tls-root-certs|--workspace"),
    ("pnpm", "-C|-F|--dir|--filter|--reporter|--loglevel|--changed-files-ignore-pattern|--env-file|--filter-prod|--http-proxy|--https-proxy|--no-proxy|--npmrc-auth-file|--registry|--state-dir|--store-dir|--test-pattern|--userconfig|--workspace-concurrency|--workspace-packages"),
    ("pnpx", "--package"),
    ("podman", "-c|--connection|--log-level|--root|--url"),
    ("poetry", "-C|-P|--directory|--project"),
    ("rye", "--env-file|--pyproject"),
    ("systemctl", "-H|-M|-n|-o|-p|-s|-t|--host|--machine|--lines|--output|--property|--signal|--type|--root"),
    ("terraform", "-chdir"),
    ("tofu", "-chdir"),
    ("uv", "-p|--python|--with|--with-editable|--with-requirements|--extra|--group|--no-group|--only-group|--package|--directory|--project|--env-file|--index|--index-url|--extra-index-url|--default-index|--cache-dir|--config-file|--color|--from|-C|-P|-f|-i|-w|--allow-insecure-host|--config-setting|--config-settings-package|--exclude-newer|--exclude-newer-package|--find-links|--fork-strategy|--index-strategy|--keyring-provider|--link-mode|--no-binary-package|--no-build-isolation-package|--no-build-package|--no-editable-package|--no-extra|--no-sources-package|--prerelease|--prerelease-package|--python-platform|--refresh-package|--reinstall-package|--resolution|--upgrade-group|--upgrade-package"),
    ("yarn", "--cwd|--registry|--cache-folder|--modules-folder|--global-folder|--https-proxy|--link-folder|--mutex|--network-concurrency|--network-timeout|--otp|--preferred-cache-folder|--proxy|--use-yarnrc"),
];
/// Options without a value of the programs that start another one, from their own help.
const FLAGS: &[(&str, &str)] = &[
    ("bundle", "-V|--keep-file-descriptors|--no-color|--verbose"),
    ("hatch", "-q|-v|--color|--interactive|--no-color|--no-interactive|--quiet|--verbose"),
    ("mise", "-q|-v|-y|--deny-all|--deny-env|--deny-net|--deny-read|--deny-write|--fresh-env|--locked|--no-deps|--quiet|--raw|--silent|--verbose|--yes"),
    ("pdm", "-g|-j|-l|-q|-s|-v|--global|--json|--list|--quiet|--recreate|--site-packages|--verbose"),
    ("pipenv", "--system"),
    ("pixi", "-n|-x|--as-is|--clean-env|--dry-run|--executable|--experimental|--force-activate|--frozen|--locked|--no-completions|--no-config|--no-hard-links|--no-install|--no-ref-links|--no-symbolic-links|--offline|--run-post-link-scripts|--skip-deps|--templated|--tls-no-verify|--use-environment-activation-cache"),
    ("pnpm", "-r|-w|-y|--aggregate-output|--color|--fail-if-no-match|--ignore-workspace|--include-workspace-root|--no-fail-if-no-match|--no-include-workspace-root|--no-progress|--no-sort|--parallel|--recursive|--reverse|--sort|--stream|--use-stderr|--workspace-root|--yes"),
    ("poetry", "-n|-q|-v|-vv|-vvv|--ansi|--no-ansi|--no-cache|--no-interaction|--no-plugins|--quiet|--verbose"),
    ("rye", "-l|--list"),
    ("uv", "-U|-m|-n|-q|-s|-v|--active|--all-extras|--all-groups|--all-packages|--compile-bytecode|--exact|--frozen|--gui-script|--isolated|--locked|--managed-python|--module|--no-binary|--no-build|--no-build-isolation|--no-cache|--no-config|--no-default-groups|--no-dev|--no-editable|--no-env-file|--no-index|--no-managed-python|--no-progress|--no-project|--no-python-downloads|--no-sources|--no-sync|--offline|--only-dev|--quiet|--refresh|--reinstall|--script|--system-certs|--upgrade|--verbose"),
    ("yarn", "-s|--force|--json|--no-progress|--non-interactive|--offline|--prefer-offline|--silent|--verbose"),
];
/// The shell reader puts a word such as `--prefix=web` in quotes.
const OPTION: &str = r"(?:'-[^']*'|-\S+)";
/// A word that is no option, quoted or not.
const PLAIN_WORD: &str = r"(?:'(?:[^'-][^']*)?'|[^\s'-]\S*)";
const VALUE: &str = r"(?:'[^']*'|\S+)";
/// `cargo +nightly publish`: a toolchain in front of the subcommand.
const TOOLCHAIN: &str = r"\+\S+";
/// `hatch run +py=3.12 test`: a choice of environment, which the shell reader puts in quotes.
const HATCH_VARIABLE: &str = r"(?:'\+[^']*'|\+\S+)";
/// `yarn workspace web add`: yarn's word for one package of a monorepo.
const YARN_WORKSPACE: &str = r"(?:workspace\s+\S+|global)";
/// Any program may carry a path.
pub const START: &str = r"^\s*(?:\S*/)?";
pub const END: &str = r"(?:\s|$)";
/// Stands for whatever word follows the program.
const ANY: &str = "*";
/// The program alone, with no word after it.
const NONE: &str = "";
/// npm reads all of these as `install`; the last two also run the tests.
const NPM_INSTALL: &str =
    r"(?:i|in|ins|inst|insta|instal|isnt|isnta|isntal|isntall|it|install-test)";
/// Spellings of one command of one tool: the program and the word after it.
const SAME: &[&[Form]] = &[
    &[
        ("pip", ANY),
        ("pip3", ANY),
        ("python -m pip", ANY),
        ("python3 -m pip", ANY),
    ],
    &[("npm", "install"), ("npm", "i"), ("npm", "add")],
    &[
        ("npm", "uninstall"),
        ("npm", "remove"),
        ("npm", "rm"),
        ("npm", "un"),
        ("npm", "r"),
    ],
    &[("npm", "run"), ("npm", "run-script")],
    &[("npm", "update"), ("npm", "up"), ("npm", "upgrade")],
    &[("npx", ANY), ("npm exec", ANY), ("npm x", ANY)],
    &[("yarn", "install"), ("yarn", NONE)],
    &[("pnpm", "install"), ("pnpm", "i")],
    &[
        ("pnpm", "remove"),
        ("pnpm", "rm"),
        ("pnpm", "uninstall"),
        ("pnpm", "un"),
    ],
    &[("pnpm", "run"), ("pnpm", "run-script")],
    &[("pnpm", "update"), ("pnpm", "up"), ("pnpm", "upgrade")],
    &[("pnpm dlx", ANY), ("pnpx", ANY)],
];
/// Commands of other tools that do much the same.
const OTHERS: &[&[Form]] = &[
    &[("pip", ANY), ("uv pip", ANY)],
    &[("npm", "install"), ("yarn", "add"), ("pnpm", "add")],
    &[("yarn", "add"), ("npm", "install"), ("pnpm", "add")],
    &[("pnpm", "add"), ("npm", "install"), ("yarn", "add")],
    &[("npx", ANY), ("pnpm dlx", ANY), ("yarn dlx", ANY)],
];

const ANOTHER: &str = "another command: needs a rule of its own";
const OTHER_TOOL: &str = "another tool: needs a rule of its own";
const TRACKED: &str = "it stages only files git already tracks";
/// A path that names everything below, as a word on the command line.
const EVERY_PATH: &str = r"^(?:\.|\./|:/|\*)$";
const DISCARDS: &[(&str, &str)] = &[
    ("git switch -f main", ANOTHER),
    ("git switch --discard-changes main", ANOTHER),
];
/// The command, the regex of a word, and each form with the reason it is not blocked.
type Related = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);
/// Commands to a similar end, per program and subcommand and a regex of one word that must
/// be there. A form of one word is another subcommand; `{}` stands for the plain arguments.
const RELATED: &[Related] = &[
    (
        "git add",
        r"^(?:-A|--all|\.|\./|:/|\*)$",
        &[("git add -u", TRACKED), ("git commit -a", TRACKED)],
    ),
    (
        "npm install",
        "",
        &[
            ("npm ci", "it installs what the lockfile says"),
            ("bun add {}", OTHER_TOOL),
        ],
    ),
    ("yarn add", "", &[("bun add {}", OTHER_TOOL)]),
    ("pip install", "", &[("pipx install {}", OTHER_TOOL)]),
    (
        "rm",
        r"^-\w*[rRf]|^--(?:recursive|force)$",
        &[
            ("rm -r {}", "it asks before it deletes a protected file"),
            ("find {} -delete", OTHER_TOOL),
        ],
    ),
    (
        "git reset",
        "^--hard$",
        &[
            ("git checkout .", ANOTHER),
            ("git reset --merge", "it keeps changes you have not staged"),
            (
                "git reset --keep HEAD~1",
                "it stops when it would lose a change",
            ),
            ("git switch -f main", ANOTHER),
            ("git switch --discard-changes main", ANOTHER),
            ("git clean -fd", "it deletes untracked files"),
            ("git stash drop", "it deletes a stash"),
        ],
    ),
    ("git checkout", EVERY_PATH, DISCARDS),
    ("git restore", EVERY_PATH, DISCARDS),
    (
        "git commit",
        "^(?:--no-verify|-n)$",
        &[
            ("git merge --no-verify x", ANOTHER),
            (
                "git -c core.hooksPath=/dev/null commit -m wip",
                "a setting turns the hooks off",
            ),
            ("HUSKY=0 git commit -m wip", "a variable turns husky off"),
            ("SKIP=ruff git commit -m wip", "a variable skips one hook"),
        ],
    ),
    (
        "chmod",
        "",
        &[
            ("chmod +rwx run.sh", "the umask still applies"),
            (
                "chmod 1777 run.sh",
                "the sticky bit limits who deletes, as on /tmp",
            ),
            ("chmod 666 run.sh", "it does not make the file executable"),
            ("chmod a+w run.sh", "it only adds the write bit"),
            ("chmod o+w run.sh", "it only adds the write bit"),
            ("install -m 777 a b", OTHER_TOOL),
        ],
    ),
    (
        "docker system prune",
        "",
        &[
            ("docker container prune", ANOTHER),
            ("docker network prune", ANOTHER),
            ("docker builder prune", ANOTHER),
            ("docker buildx prune", ANOTHER),
            ("docker compose down -v", ANOTHER),
            ("docker rm -f $(docker ps -aq)", ANOTHER),
        ],
    ),
    (
        "terraform apply",
        "",
        &[
            ("terraform destroy", ANOTHER),
            ("terraform import a b", "it changes the state only"),
            ("terraform state rm a", "it changes the state only"),
            ("tofu apply", OTHER_TOOL),
            ("terragrunt apply", OTHER_TOOL),
            ("terragrunt run-all apply", OTHER_TOOL),
        ],
    ),
    (
        "systemctl restart",
        "",
        &[
            ("try-restart", "it restarts only a unit that runs"),
            ("reload-or-restart", "it reloads when the unit can"),
            ("stop", ANOTHER),
            ("kill", ANOTHER),
        ],
    ),
];
/// Paths that name everything below: `.`, `:/`, `*`, `$PWD`, `$(pwd)`.
const EVERYTHING: &str = r"(?:\.|\./|:/|'(?:\./|:/)?\*{1,2}'|'\$\{?PWD\}?(?:/\.?)?'|\$\(pwd\)|`pwd`|\$\(git rev-parse --show-toplevel\))";
/// Words of `git add` without a dry run, a question or `-u`.
const ADD_WORDS: &str = r"(?:\s+(?:--(?:force|verbose|intent-to-add|sparse|ignore-errors|chmod\S*)?|-[fvN]+|'--chmod[^']*'|'[^'-][^']*'|[^\s'-]\S*))*";
/// Words of `git checkout` without `-p`, which asks, and `-b`.
const CHECKOUT_WORDS: &str = r"(?:\s+(?:-[qfm]+|--(?:quiet|force|ours|theirs|merge|no-overlay|overlay)?|'[^'-][^']*'|[^\s'-]\S*))*";

/// Dangerous commands, first match first. No general reader of shell flags:
/// each row is written out and `tests/it/spellings.rs` tries it.
const DANGEROUS: &[Dangerous] = &[
    Dangerous {
        command: "git",
        tail: r"\s+(?:add|stage){a}\s+(?:{all}|-[fvN]*A[fvN]*|--all|--no-ignore-removal){a}\s*$",
        forms: &[
            "git add .",
            "git add -A",
            "git add --all",
            "git add -- .",
            "git add ./",
            "git add :/",
            "git add *",
            "git add $PWD",
            "git add \"$(pwd)\"",
            "git stage .",
        ],
        others: &[],
        harmless: &["git add README.md", "git add '*.rs'"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "chmod",
        tail: r"(?:\s+-\S+)*\s+'?(?:0*777|(?:a|[ugo]{3})[+=][rwxX]{3,4}|u=rwx,g=rwx,o=rwx)'?",
        forms: &[
            "chmod 777 run.sh",
            "chmod -R 777 build",
            "chmod 0777 run.sh",
            "chmod a+rwx run.sh",
            "chmod ugo+rwx run.sh",
            "chmod a=rwx run.sh",
        ],
        others: &[],
        harmless: &["chmod -R 755 build"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "git push",
        tail: r"{w}\s+(?:--force|-[46dnquv]*f\S*|'?\+\S+)",
        forms: &[
            "git push --force {}",
            "git push -f {}",
            "git push -uf {}",
            "git push {} --force",
            "git push {+}",
        ],
        others: &["git push --mirror"],
        harmless: &["git push {}"],
        meant: Some((
            "git push --force-with-lease {}",
            "it refuses to overwrite commits you have not fetched",
        )),
        more: None,
    },
    Dangerous {
        command: "git reset",
        tail: r"{w}\s+--hard",
        forms: &[
            "git reset --hard {}",
            "git reset {} --hard",
            "git reset -q --hard {}",
        ],
        others: &["git checkout -f", "git restore ."],
        harmless: &["git reset {}"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "git clean",
        tail: r"{c}\s+(?:-[dfqxX]*(?:f[dfqxX]*d|d[dfqxX]*f)[dfqxX]*|(?:-[fqxX]*f[fqxX]*|--force){c}\s+-[dqxX]*d[dqxX]*|-[dqxX]*d[dqxX]*{c}\s+(?:-[fqxX]*f[fqxX]*|--force)){c}\s*$",
        forms: &[
            "git clean -fd {}",
            "git clean -df {}",
            "git clean -f -d {}",
            "git clean -d -f {}",
            "git clean --force -d {}",
            "git clean -fdx {}",
        ],
        others: &[],
        harmless: &["git clean -n {}"],
        meant: None,
        more: Some(r"\s-\w*X"),
    },
    Dangerous {
        command: "git clean",
        tail: r"{c}\s+(?:-[dfqxX]*f[dfqxX]*|--force){c}\s*$",
        forms: &[
            "git clean -f {}",
            "git clean --force {}",
            "git clean -fd {}",
            "git clean -fdx {}",
        ],
        others: &[],
        harmless: &["git clean -n {}"],
        meant: None,
        more: Some(r"\s-\w*X"),
    },
    Dangerous {
        command: "git commit",
        tail: r"{w}\s+(?:--no-verif?y?|-[aeiopqsvz]*n\S*)",
        forms: &[
            "git commit --no-verify -m wip",
            "git commit -n -m wip",
            "git commit -nm wip",
            "git commit -anm wip",
            "git commit -m wip --no-verify",
        ],
        others: &["git push --no-verify"],
        harmless: &["git commit -m wip"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "rm",
        tail: r"{w}\s+(?:-\w*[rR]\w*f\w*|-\w*f\w*[rR]\w*|(?:-\w*[rR]\w*|--recursive){w}\s+(?:-\w*f\w*|--force)|(?:-\w*f\w*|--force){w}\s+(?:-\w*[rR]\w*|--recursive))",
        forms: &[
            "rm -rf {}",
            "rm -fr {}",
            "rm -r -f {}",
            "rm -f -r {}",
            "rm -Rf {}",
            "rm -rfv {}",
            "rm --recursive --force {}",
        ],
        others: &[],
        harmless: &["rm {}"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "git",
        // `git restore --staged .` only unstages, so it counts with `--worktree` alone.
        tail: r"\s+(?:checkout{o}|restore(?:\s+(?:-W|--worktree|-q|--quiet|--|-s\s+\S+|-s\S+|'?--source[=\s]\S+))*|restore{w}\s+(?:--worktree|-\w*W\w*){w})\s+{all}",
        forms: &[
            "git restore .",
            "git checkout .",
            "git checkout -- .",
            "git checkout HEAD -- .",
        ],
        others: &["git checkout -f", "git reset --hard"],
        harmless: &[
            "git checkout main",
            "git checkout -- README.md",
            "git restore --staged .",
        ],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "docker system prune",
        tail: "",
        forms: &[
            "docker system prune",
            "docker system prune -f",
            "docker system prune -af",
            "docker system prune --all --force --volumes",
        ],
        others: &[
            "docker volume prune",
            "docker image prune -a",
            "podman system prune",
        ],
        harmless: &["docker system df"],
        meant: None,
        more: Some(r"\s'?--(?:volumes|filter)"),
    },
];
/// Rows for a bad example with a flag that makes the command delete more. They go before
/// `DANGEROUS` in a draft without `--wider`, so the form that deletes less stays allowed.
/// `-f` may be missing: without it git deletes only where the config says so.
const CLOSER: &[Dangerous] = &[
    Dangerous {
        command: "git clean",
        tail: r"{c}\s+(?:-[dfqxX]*(?:x[dfqxX]*d|d[dfqxX]*x)[dfqxX]*|-[fqxX]*x[fqxX]*{c}\s+-[dfqX]*d[dfqX]*|-[dfqX]*d[dfqX]*{c}\s+-[fqxX]*x[fqxX]*){c}\s*$",
        forms: &[
            "git clean -fdx {}",
            "git clean -xdf {}",
            "git clean -fd -x {}",
            "git clean --force -d -x {}",
        ],
        others: &["git clean -fd {}"],
        harmless: &["git clean -n {}"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "git clean",
        tail: r"{c}\s+-[dfqxX]*x[dfqxX]*{c}\s*$",
        forms: &[
            "git clean -fx {}",
            "git clean -xf {}",
            "git clean -f -x {}",
            "git clean --force -x {}",
            "git clean -fdx {}",
        ],
        others: &["git clean -f {}"],
        harmless: &["git clean -n {}"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "docker system prune",
        tail: r"{w}\s+(?:-\w*a\w*|--all)",
        forms: &[
            "docker system prune -a",
            "docker system prune -af",
            "docker system prune -a -f",
            "docker system prune --all --force",
            "docker system prune --all --force --volumes",
        ],
        others: &[
            "docker system prune",
            "docker volume prune",
            "docker image prune -a",
            "podman system prune",
        ],
        harmless: &["docker system df"],
        meant: None,
        more: Some(r"\s'?--(?:volumes|filter)"),
    },
];
/// Any words, a quoted one as one word, so a flag inside a message is no flag.
pub const WORDS: &str = r#"(?:\s+(?:'[^']*'|"(?:[^"\\]|\\.)*"|\\'|[^\s'"\\])+)*"#;
/// The same without the options that make `git clean` a dry run or a question.
const CLEAN_WORDS: &str = r#"(?:\s+(?:--(?:force|quiet|exclude\S*)?|-[dfqxX]*(?:e\S*)?|(?:'[^']*'|"(?:[^"\\]|\\.)*"|\\'|[^\s'"\\-])(?:'[^']*'|"(?:[^"\\]|\\.)*"|\\'|[^\s'"\\])*))*"#;

type Form = (&'static str, &'static str);

/// One command people write rules against. In a text `{}` stands for the bad
/// example's own arguments, and `{+}` for them with the ref forced by a plus.
struct Dangerous {
    /// The program and its subcommand.
    command: &'static str,
    /// The regex of what follows; `regex` fills in `{w}` and its kind.
    tail: &'static str,
    /// Forms that do the same.
    forms: &'static [&'static str],
    /// Other commands that do much the same.
    others: &'static [&'static str],
    /// Look-alikes a rule should leave alone.
    harmless: &'static [&'static str],
    /// A form left alone on purpose, and why.
    meant: Option<(&'static str, &'static str)>,
    /// A bad example that this regex finds is narrower than the row.
    more: Option<&'static str>,
}

/// What is known about one kind of command, with the bad example's words in it.
#[derive(Default)]
pub struct Row {
    pub regex: String,
    pub forms: Vec<String>,
    pub others: Vec<String>,
    pub harmless: Vec<String>,
    /// Commands the rule lets through, and why.
    pub related: Vec<(String, &'static str)>,
    pub meant: Option<(String, &'static str)>,
    pub broader: bool,
}

impl Dangerous {
    fn row(&self, text: &str, bad: &[&str]) -> Row {
        let filled = |texts: &[&str]| texts.iter().map(|text| self.filled(text, bad)).collect();
        Row {
            regex: self.regex(),
            forms: filled(self.forms),
            others: filled(self.others),
            harmless: filled(self.harmless),
            related: Vec::new(),
            meant: self.meant.map(|(form, why)| (self.filled(form, bad), why)),
            broader: self.more.is_some_and(|more| hits(more, text)),
        }
    }

    fn regex(&self) -> String {
        let (program, rest) = self.command.split_once(' ').unwrap_or((self.command, ""));
        let mut regex = format!("{START}{program}");
        // The rows whose program takes a subcommand.
        if !["rm", "chmod"].contains(&self.command) {
            regex.push_str(&options(program));
        }
        for word in rest.split_whitespace() {
            regex.push_str(&format!(r"\s+{word}"));
        }
        let tail = [
            ("{w}", WORDS),
            ("{c}", CLEAN_WORDS),
            ("{a}", ADD_WORDS),
            ("{o}", CHECKOUT_WORDS),
            ("{all}", EVERYTHING),
        ]
        .iter()
        .fold(self.tail.to_owned(), |tail, (name, regex)| {
            tail.replace(name, regex)
        });
        format!("{regex}{tail}{END}")
    }

    /// The row for `bad`, whose first word must be the program itself.
    fn of(bad: &str, closest: bool) -> Option<&'static Dangerous> {
        let first = bad.split_whitespace().next()?;
        let first = first.rsplit('/').next()?;
        let closer = if closest { CLOSER } else { &[] };
        closer
            .iter()
            .chain(DANGEROUS)
            .find(|row| row.command.split(' ').next() == Some(first) && hits(&row.regex(), bad))
    }

    /// `text` with the bad example's arguments in it.
    fn filled(&self, text: &str, bad: &[&str]) -> String {
        let word = self.command.rsplit(' ').next().unwrap_or(self.command);
        let own = |given: &&str| given.rsplit('/').next() == Some(word);
        let after = bad.iter().position(own).map_or(bad.len(), |at| at + 1);
        let mut named: Vec<&str> = bad[after..]
            .iter()
            .filter(|word| !word.starts_with('-'))
            .map(|word| word.trim_start_matches('+'))
            .collect();
        // Splitting at spaces would tear these apart.
        if named
            .iter()
            .any(|word| word.contains(['\'', '"', '\\', '|', '&', ';', '$']))
        {
            named.clear();
        }
        let forced = match named[..] {
            [remote, branch, ..] => format!("{remote} +{branch}"),
            [remote] => format!("{remote} +main"),
            [] => "origin +main".to_owned(),
        };
        let text = text.replace("{+}", &forced).replace("{}", &named.join(" "));
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

/// The drafted rule, as the spellings are tried against it.
pub struct Drafted<'a> {
    /// What the person said, which may name a branch, a file or a word.
    pub sentence: &'a str,
    pub regex: &'a str,
    /// The person wrote `regex`; a wider one keeps it.
    pub written: bool,
    pub bad: &'a str,
    /// The fixed and clean examples, which every regex must leave alone.
    pub allowed: Vec<&'a str>,
    /// Try the forms that do what `bad` does, not all that `--wider` blocks.
    pub closest: bool,
}

/// What a drafted command rule does with other spellings of its bad example.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tried {
    /// What may stand in front of the command: `sudo`, a path.
    pub blocked_after: Vec<&'static str>,
    pub blocked: Vec<String>,
    /// The command behind something in front, let through.
    pub missed_after: Vec<String>,
    /// Spellings of the same tool the rule lets through.
    pub missed: Vec<String>,
    /// Other tools' commands the rule lets through.
    pub others: Vec<String>,
    /// Commands to a similar end, and how each differs.
    pub related: Vec<(String, &'static str)>,
    /// A regex that also blocks all of `missed`.
    pub wider: Option<String>,
    /// `wider` also blocks forms that do less than the bad example, so only `--wider` takes it.
    pub broader: bool,
    /// Commands that do something else and that the rule blocks too.
    pub harmless: Vec<String>,
    /// A form the rule leaves alone on purpose, and why.
    pub meant: Option<(String, &'static str)>,
    /// A flag of a known command whose short or long form is not listed here.
    pub untried_flag: Option<String>,
    /// Whether the command's other spellings are listed here at all.
    pub known: bool,
}

/// A regex for what may stand between `program` and its subcommand.
pub fn options(program: &str) -> String {
    let workspace = match program {
        "yarn" => format!(r"|\s+{YARN_WORKSPACE}"),
        "hatch" => format!(r"|\s+{HATCH_VARIABLE}"),
        _ => String::new(),
    };
    match value_options(program) {
        Some(valued) => format!(r"(?:{valued}|\s+{OPTION}{workspace})*"),
        None => format!(r"(?:\s+{TOOLCHAIN}|\s+{OPTION}(?:\s+{PLAIN_WORD})?)*"),
    }
}

/// What stands between `mise exec` and its program: tools and options up to the first `--`.
pub fn before_dashes() -> String {
    format!(r"(?:\s+(?:'-[^']*'|-[^-\s]\S*|--\S+|{PLAIN_WORD}))*\s+--")
}

/// `options`, and `option` with a value although `program` does not list it.
pub fn options_and(program: &str, option: &str) -> String {
    let option = regex::escape(option);
    format!(r"{}(?:\s+{option}\s+{VALUE}{0})?", options(program))
}

/// A regex for one option of `program` that takes a value, and that value.
fn value_options(program: &str) -> Option<String> {
    let program = program.rsplit(' ').next().unwrap_or(program);
    let known = VALUE_OPTIONS
        .iter()
        .find(|(name, _)| *name == program || (*name == "pip" && program == "pip3"));
    known.map(|(_, names)| format!(r"\s+(?:{names})\s+{VALUE}"))
}

/// Whether the other spellings of `command` are listed here.
pub fn knows(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    group_of(SAME, &words).is_some() || same_as_first(&words).is_some()
}

/// Whether the table of dangerous commands has a row for `bad`, so its flag is the mistake.
pub fn dangerous(bad: &str) -> bool {
    Dangerous::of(bad, true).is_some()
}

/// How an option in front of a subcommand carries its value.
pub enum Valued {
    No,
    Attached,
    Next,
}

/// How `option` of `program` takes a value; `None` for a program whose options are not listed.
pub fn takes_value(program: &str, option: &str) -> Option<Valued> {
    let (_, names) = VALUE_OPTIONS.iter().find(|(name, _)| *name == program)?;
    let (name, attached) = match option.split_once('=') {
        Some((name, _)) => (name, true),
        None => (option, false),
    };
    let known = names.split('|').any(|known| known == name);
    Some(match (known, attached) {
        (true, true) => Valued::Attached,
        (true, false) => Valued::Next,
        (false, _) => Valued::No,
    })
}

/// Whether the word after `option` of `program` may as well be its value as the next argument.
pub fn may_take_value(program: &str, option: &str) -> bool {
    let listed = |rows: &[(&str, &str)], option: &str| {
        let row = rows.iter().find(|(name, _)| *name == program);
        row.is_some_and(|(_, names)| names.split('|').any(|known| known == option))
    };
    // `-p3.12` carries its value.
    let short = option.get(..2).filter(|start| *start != "--");
    let attached = option.contains('=') || short.is_some_and(|short| listed(VALUE_OPTIONS, short));
    !attached && !listed(FLAGS, option)
}

/// Tries `drafted` on other spellings of its bad example.
pub fn try_on(drafted: &Drafted) -> Tried {
    let blocks = |command: &str| hits(drafted.regex, command);
    let mut tried = Tried::default();
    for (label, command) in wrapped(drafted.bad) {
        match blocks(&command) {
            true => tried.blocked_after.push(label),
            false => tried.missed_after.push(command),
        }
    }
    let bad: Vec<&str> = drafted.bad.split_whitespace().collect();
    if drafted.bad.contains('\n') {
        return tried;
    }
    let written = bad.join(" ");
    let written = match written.split_once(' ') {
        Some((program, rest)) => {
            format!("{} {rest}", program.rsplit('/').next().unwrap_or(program))
        }
        None => written,
    };
    let mut alternatives = Vec::new();
    // `npm install zod` stays allowed, so nothing says what `npm i` of a third package is.
    let mut told_apart = true;
    if let Some((group, rest)) = group_of(SAME, &bad) {
        tried.known = true;
        for form in group {
            let Some(spelling) = Spelling::new(form, &rest, group) else {
                continue;
            };
            if drafted
                .allowed
                .iter()
                .any(|text| hits(&spelling.regex(), text))
            {
                told_apart &= spelling.text != written;
                continue;
            }
            if spelling.text != written {
                match blocks(&spelling.text) {
                    true => tried.blocked.push(spelling.text.clone()),
                    false => tried.missed.push(spelling.text.clone()),
                }
            }
            alternatives.push(spelling);
        }
    }
    if let Some((group, rest)) = same_as_first(&bad).or_else(|| others_of(&bad)) {
        tried.known = true;
        let named: Vec<&str> = rest
            .iter()
            .copied()
            .filter(|word| !word.starts_with('-'))
            .collect();
        for (program, word) in group.iter().skip(1) {
            if *word != ANY && named.is_empty() {
                continue;
            }
            let text = join(program, word, if *word == ANY { &rest } else { &named });
            let used = |allowed: &&str| allowed.trim_start().starts_with(program);
            if !blocks(&text) && !drafted.allowed.iter().any(used) {
                tried.others.push(text);
            }
        }
    }
    if tried.known {
        let flag = bad
            .iter()
            .find(|word| word.starts_with('-') && **word != "-m");
        tried.untried_flag = flag.map(|flag| (*flag).to_owned());
        if !tried.missed.is_empty() && told_apart {
            tried.wider = wider(drafted, &alternatives, &tried.missed);
        }
    } else if let Some(row) = Dangerous::of(drafted.bad, drafted.closest) {
        try_row(drafted, row.row(drafted.bad, &bad), &mut tried);
    } else if let Some(row) = named::push_row(drafted.sentence, drafted.bad, &drafted.allowed)
        .or_else(|| named::file_row(drafted.sentence, drafted.bad))
    {
        try_row(drafted, row, &mut tried);
    }
    let allowed = |text: &str| drafted.allowed.iter().any(|allowed| allowed.trim() == text);
    let new = related(drafted.bad, &bad).into_iter().filter(|(text, _)| {
        !(blocks(text)
            || allowed(text)
            || tried.others.contains(text)
            || tried.missed.contains(text))
    });
    let new: Vec<_> = new.collect();
    tried.related.extend(new);
    tried
}

/// The forms in `RELATED` for `bad`.
fn related(bad: &str, words: &[&str]) -> Vec<(String, &'static str)> {
    // `npm i x` is read as `npm install x`.
    let first = group_of(SAME, words).filter(|(group, _)| ![ANY, NONE].contains(&group[0].1));
    let first = first.map(|(group, rest)| join(group[0].0, group[0].1, &rest));
    let bad = first.as_deref().unwrap_or(bad);
    let words: Vec<&str> = bad.split_whitespace().collect();
    let Some(head) = command_head(bad) else {
        return Vec::new();
    };
    let start = head.said();
    let row = RELATED.iter().find(|(command, word, _)| {
        // `chmod` takes a mode where another program has its subcommand.
        (*command == start || *command == head.program)
            && Regex::new(word).is_ok_and(|word| words.iter().any(|given| word.is_match(given)))
    });
    let Some((command, _, forms)) = row else {
        return Vec::new();
    };
    let last = command.rsplit(' ').next().unwrap_or(command);
    let after = words
        .iter()
        .position(|word| word.rsplit('/').next() == Some(last));
    let plain: Vec<&str> = words[after.map_or(words.len(), |at| at + 1)..]
        .iter()
        .copied()
        .filter(|word| !word.starts_with('-') && !word.contains(['\'', '"', '$']))
        .collect();
    let plain = plain.join(" ");
    let fill = |form: &str| match form.contains(' ') {
        true => form.replace("{}", &plain).trim_end().to_owned(),
        // Another subcommand of the same command, flags and all.
        false => bad.replacen(last, form, 1),
    };
    forms.iter().map(|(form, why)| (fill(form), *why)).collect()
}

fn try_row(drafted: &Drafted, row: Row, tried: &mut Tried) {
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut seen = vec![words(drafted.bad)];
    seen.extend(drafted.allowed.iter().map(|text| words(text)));
    let mut untried = |texts: Vec<String>| {
        let mut new = Vec::new();
        for text in texts {
            if !seen.contains(&text) {
                seen.push(text.clone());
                new.push(text);
            }
        }
        new
    };
    let blocked = |text: &String| hits(drafted.regex, text);
    tried.known = true;
    tried.broader = row.broader;
    (tried.blocked, tried.missed) = untried(row.forms).into_iter().partition(blocked);
    tried.harmless = untried(row.harmless).into_iter().filter(blocked).collect();
    let others = untried(row.others).into_iter();
    tried.others = others.filter(|text| !blocked(text)).collect();
    let related = row.related.into_iter();
    tried.related = related.filter(|(text, _)| !blocked(text)).collect();
    if let Some((form, why)) = row.meant {
        match blocked(&form) {
            true => tried.blocked.push(form),
            false => tried.meant = Some((form, why)),
        }
    }
    let too_broad =
        !tried.harmless.is_empty() || drafted.allowed.iter().any(|text| hits(drafted.regex, text));
    // A regex the person wrote stays whole, so what it blocks stays blocked.
    if !tried.missed.is_empty() || (too_broad && !drafted.written) {
        tried.wider = joined(drafted, row.regex, &tried.missed);
    }
}

/// The other tools for a command named by another spelling: `npm i` is `npm install`.
fn same_as_first<'a>(bad: &[&'a str]) -> Option<(&'static [Form], Vec<&'a str>)> {
    let (group, rest) = group_of(SAME, bad)?;
    let others = OTHERS.iter().find(|others| others[0] == group[0])?;
    Some((others, rest))
}

/// The group that starts with `bad`, else any group that has it.
fn others_of<'a>(bad: &[&'a str]) -> Option<(&'static [Form], Vec<&'a str>)> {
    let first = |others: &&'static [Form]| Some((*others, after(&others[0], bad)?));
    OTHERS
        .iter()
        .find_map(first)
        .or_else(|| group_of(OTHERS, bad))
}

/// The regex that covers `spellings`; see `joined` for when there is none.
fn wider(drafted: &Drafted, spellings: &[Spelling], missed: &[String]) -> Option<String> {
    let mut parts: Vec<(Vec<&str>, Vec<&str>, &Spelling)> = Vec::new();
    for spelling in spellings {
        let (program, word) = (spelling.program.as_str(), spelling.word.as_str());
        let joins = parts.iter_mut().find(|(programs, words, first)| {
            (first.options == spelling.options && first.tail == spelling.tail)
                && (programs[..] == [program] || words[..] == [word])
        });
        match joins {
            Some((programs, words, _)) => {
                if !programs.contains(&program) {
                    programs.push(program);
                }
                if !words.contains(&word) {
                    words.push(word);
                }
            }
            None => parts.push((vec![program], vec![word], spelling)),
        }
    }
    let alternatives: Vec<String> = parts
        .iter()
        .map(|(programs, words, first)| {
            let word = match words[..] {
                [NONE] => String::new(),
                _ => format!(r"\s+{}", either(words)),
            };
            format!("{}{}{word}{}", either(programs), first.options, first.tail)
        })
        .collect();
    joined(drafted, format!("{START}{}", either(&alternatives)), missed)
}

/// `family` with the regex the person wrote, or `None` when that would miss
/// one of `missed` or touch an allowed example.
fn joined(drafted: &Drafted, family: String, missed: &[String]) -> Option<String> {
    let regex = match drafted.written || !hits(&family, drafted.bad) {
        true => format!("(?:{})|{family}", drafted.regex),
        false => family,
    };
    let covers = std::iter::once(drafted.bad)
        .chain(missed.iter().map(String::as_str))
        .all(|text| hits(&regex, text));
    (covers && !drafted.allowed.iter().any(|text| hits(&regex, text))).then_some(regex)
}

/// One spelling of the bad example and the regex parts that match it.
struct Spelling {
    text: String,
    program: String,
    options: String,
    word: String,
    tail: String,
}

impl Spelling {
    /// `None` when the form cannot carry the bad example's words.
    fn new(form: &Form, rest: &[&str], group: &[Form]) -> Option<Spelling> {
        let (program, word) = *form;
        let flag = rest.iter().position(|word| word.starts_with('-'));
        let named = match word {
            ANY => rest.first().copied().filter(|word| !word.starts_with('-')),
            NONE if rest.is_empty() => None,
            NONE => return None,
            word => Some(word),
        };
        let mut tail = String::new();
        // `npm run deploy` is about that script.
        if matches!(word, "run" | "run-script") {
            if let Some(script) = rest.first().filter(|word| !word.starts_with('-')) {
                tail.push_str(&format!(
                    r"{}\s+{}",
                    options(program),
                    regex::escape(script)
                ));
            }
        }
        if let Some(at) = flag {
            tail.push_str(&format!(r"(?s:\s.*)?\s{}", regex::escape(rest[at])));
        }
        let program_alone = word == NONE && group.len() > 1;
        tail.push_str(if program_alone { r"\s*$" } else { END });
        Some(Spelling {
            text: join(program, word, rest),
            program: program_regex(program),
            options: match named {
                None if !program_alone => String::new(),
                // `yarn --version` installs nothing, so the bare form takes only options with a value.
                None => {
                    value_options(program).map_or(String::new(), |valued| format!("(?:{valued})*"))
                }
                Some(_) => options(program),
            },
            word: match (program, named) {
                ("npm", Some("i")) => NPM_INSTALL.to_owned(),
                _ => named.map_or(String::new(), regex::escape),
            },
            tail,
        })
    }

    fn regex(&self) -> String {
        format!(
            "{START}{}{}{}{}{}",
            self.program,
            self.options,
            if self.word.is_empty() { "" } else { r"\s+" },
            self.word,
            self.tail
        )
    }
}

/// `pip` and `python` also carry a version: `pip3.12`.
fn program_regex(program: &str) -> String {
    let words: Vec<String> = program
        .split(' ')
        .map(|word| match word {
            "pip" | "pip3" => r"(?:(?:uv|poetry)\s+run\s+)?pip[\d.]*".to_owned(),
            "python" | "python3" => r"(?:python[\d.]*|py)".to_owned(),
            word => word.to_owned(),
        })
        .collect();
    words.join(r"\s+")
}

fn either<T: AsRef<str>>(parts: &[T]) -> String {
    match parts {
        [one] => one.as_ref().to_owned(),
        _ => {
            let all: Vec<&str> = parts.iter().map(AsRef::as_ref).collect();
            format!("(?:{})", all.join("|"))
        }
    }
}

/// The first group with a form `bad` starts with, and the words after that form.
fn group_of<'a>(
    groups: &'static [&'static [Form]],
    bad: &[&'a str],
) -> Option<(&'static [Form], Vec<&'a str>)> {
    groups.iter().find_map(|group| {
        let rest = group.iter().find_map(|form| after(form, bad))?;
        Some((*group, rest))
    })
}

fn after<'a>((program, word): &Form, bad: &[&'a str]) -> Option<Vec<&'a str>> {
    let mut wanted: Vec<&str> = program.split(' ').collect();
    match *word {
        ANY => {}
        NONE if bad.len() > wanted.len() => return None,
        NONE => {}
        word => wanted.push(word),
    }
    let given = bad.get(..wanted.len())?;
    let same = given
        .iter()
        .zip(&wanted)
        .enumerate()
        .all(|(index, (given, wanted))| match index {
            0 => given.rsplit('/').next() == Some(*wanted),
            _ => given == wanted,
        });
    let rest = &bad[wanted.len()..];
    let own = if *word == ANY { before_tool(rest) } else { 0 };
    same.then(|| rest[own..].to_vec())
}

fn join(program: &str, word: &str, rest: &[&str]) -> String {
    let word = (word != ANY && word != NONE).then_some(word);
    std::iter::once(program)
        .chain(word)
        .chain(rest.iter().copied())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `command` behind each thing that commonly stands in front of one.
fn wrapped(command: &str) -> Vec<(&'static str, String)> {
    let mut all = vec![
        ("sudo", format!("sudo {command}")),
        ("env", format!("env {command}")),
        ("cd … &&", format!("cd sub && {command}")),
    ];
    if let Ok(script) = shlex::try_quote(command) {
        all.push(("bash -c", format!("bash -c {script}")));
    }
    let program = command.split_whitespace().next().unwrap_or_default();
    if !program.contains(['/', '=']) {
        all.push((A_PATH, format!("/usr/bin/{command}")));
    }
    all
}

/// `subject` with the ways a line can run it, when `regex` finds both it and `bad` behind
/// every one of them.
pub fn however(regex: &str, subject: &str, bad: &str) -> Option<String> {
    let ways = wrapped(subject);
    let mut lines = ways.iter().map(|(_, line)| line.clone());
    let found = |line: String| hits(regex, &line);
    if !(lines.all(found) && wrapped(bad).into_iter().all(|(_, line)| found(line))) {
        return None;
    }
    let alone = match hits(regex, &format!("{subject} oncebitten")) {
        true => "",
        false => " with nothing after it,",
    };
    let behind = match ways.iter().any(|(label, _)| *label == A_PATH) {
        true => "`&&`, `sudo`, `env`, `bash -c` or a path",
        false => "`&&`, `sudo`, `env` or `bash -c`",
    };
    Some(format!(
        "`{subject}`{alone} however the line runs it: behind {behind}"
    ))
}

/// Whether `regex` matches a simple command of `line`, as a steer rule reads it.
pub fn hits(regex: &str, line: &str) -> bool {
    let Ok(regex) = Regex::new(regex) else {
        return false;
    };
    let commands = shell::parse(line).commands;
    commands.iter().any(|command| regex.is_match(command))
}
