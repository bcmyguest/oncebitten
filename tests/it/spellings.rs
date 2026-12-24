use oncebitten::shell;
use oncebitten::spellings::{try_on, Drafted, Tried};
use oncebitten::triage::draft::{command_trigger, default_trigger};
use regex::Regex;

fn tried(bad: &str, allowed: &[&str], regex: &str, written: bool) -> Tried {
    try_on(&Drafted {
        regex,
        written,
        bad,
        allowed: allowed.to_vec(),
        closest: false,
    })
}

/// What a draft of `bad` without a flag tried and blocks.
fn by_default(bad: &str, allowed: &[&str]) -> (Tried, String) {
    let regex = default_trigger(bad, allowed);
    let tried = try_on(&Drafted {
        regex: &regex,
        written: false,
        bad,
        allowed: allowed.to_vec(),
        closest: true,
    });
    (tried, regex)
}

fn blocks(regex: &str, line: &str) -> bool {
    let regex = Regex::new(regex).unwrap();
    let commands = shell::parse(line).commands;
    commands.iter().any(|command| regex.is_match(command))
}

fn assert_blocks(regex: &str, blocked: &[&str], left_alone: &[&str]) {
    for line in blocked {
        assert!(blocks(regex, line), "misses {line}: {regex}");
    }
    for line in left_alone {
        assert!(!blocks(regex, line), "blocks {line}: {regex}");
    }
}

#[test]
fn a_drafted_trigger_needs_the_subcommand_in_its_place() {
    for (bad, blocked, left_alone) in [
        (
            "npm install",
            &[
                "npm install left-pad",
                "npm --prefix tests install",
                "npm --prefix=tests install",
                "npm --prefix 'my dir' install",
                "npm --silent install",
            ][..],
            &[
                "npm run install",
                "npm help install",
                "npm view install",
                "npm test -- install",
                "npm --silent run install",
                "npm --prefix tests run install",
                "npm installer",
            ][..],
        ),
        (
            "pip install requests",
            &[
                "pip --no-cache-dir install x",
                "/opt/venv/bin/pip install x",
            ],
            &["pip list", "pip download install", "pip-compile install"],
        ),
        (
            "python -m pip install x",
            &["python -m pip install y"],
            &["python -m pytest", "python -m pip list"],
        ),
        (
            "git push --force origin main",
            &["git -C repo push origin dev --force"],
            &["git push origin main", "git --no-pager stash push --force"],
        ),
        (
            "git commit --no-verify -m x",
            &["git commit --no-verify -m 'one\n\ntwo'"],
            &["git commit -m 'one'"],
        ),
        (
            "kubectl delete pod",
            &[
                "kubectl -n prod delete pod",
                "kubectl -n \"$NS\" delete pod",
                "kubectl -l app=web delete pod",
                "kubectl --context=a delete pod",
            ],
            &["kubectl get delete"],
        ),
        (
            "yarn add lodash",
            &["yarn workspace web add lodash", "yarn --cwd web add lodash"],
            &["yarn run add", "yarn workspace add test"],
        ),
        (
            "cargo publish",
            &["cargo +nightly publish", "cargo +1.80 --locked publish"],
            &["cargo +nightly build"],
        ),
        (
            "npm exec prettier",
            &["npm exec -- prettier .", "npm exec --yes prettier"],
            &["npm exec cowsay", "npm run prettier"],
        ),
    ] {
        assert_blocks(&command_trigger(bad), blocked, left_alone);
    }
}

#[test]
fn the_wider_regex_covers_the_same_tool_and_no_other_command() {
    for (bad, fixed, missed, blocked, left_alone) in [
        (
            "pip install requests",
            "uv add requests",
            &[
                "pip3 install requests",
                "python -m pip install requests",
                "python3 -m pip install requests",
            ][..],
            &["pip3.12 install x", "python3.12 -m pip --quiet install x"][..],
            &["uv pip install x", "python -m pytest install", "pip list"][..],
        ),
        (
            "npm install left-pad",
            "npm ci",
            &["npm i left-pad", "npm add left-pad"],
            &["npm --prefix web i"],
            &["npm run add", "npm ci", "npm init"],
        ),
        (
            "npm i",
            "npm ci",
            &["npm install", "npm add"],
            &["npm install x"],
            &["npm run i"],
        ),
        (
            "npx cowsay hi",
            "npm run cowsay",
            &["npm exec cowsay hi", "npm x cowsay hi"],
            &["npx --yes cowsay"],
            &["npm run cowsay", "npx prettier"],
        ),
        (
            "yarn install",
            "pnpm install",
            &["yarn"],
            &["yarn --cwd web", "yarn --silent install"],
            &[
                "yarn add x",
                "yarn test",
                "yarn --version",
                "yarn -v",
                "yarn --help",
            ],
        ),
        (
            "pnpm remove x",
            "npm uninstall x",
            &["pnpm rm x", "pnpm uninstall x", "pnpm un x"],
            &["pnpm --filter web rm x"],
            &["pnpm run rm"],
        ),
    ] {
        let tried = tried(bad, &[fixed], &command_trigger(bad), false);
        assert_eq!(tried.missed, missed, "{bad}");
        assert_eq!(tried.blocked_after.len(), 5, "{bad}: {tried:?}");
        let wider = tried.wider.unwrap_or_else(|| panic!("no wider {bad}"));
        assert_blocks(&wider, &[bad], &[fixed]);
        assert_blocks(&wider, missed, &[]);
        assert_blocks(&wider, blocked, left_alone);
    }
}

#[test]
fn a_bad_example_with_a_path_is_not_its_own_other_spelling() {
    let bad = "/usr/bin/pip install x";
    let tried = tried(bad, &["uv add x"], &command_trigger(bad), false);
    assert_eq!(tried.blocked, Vec::<String>::new());
    assert_eq!(tried.missed.len(), 3, "{tried:?}");
}

#[test]
fn a_spelling_the_person_allows_stays_allowed() {
    let bad = "pip install x";
    let allowed = ["python -m pip install x"];
    let tried = tried(bad, &allowed, &command_trigger(bad), false);
    assert_eq!(tried.missed, ["pip3 install x"]);
    assert_blocks(
        &tried.wider.unwrap(),
        &["pip3 install x"],
        &["python -m pip install x", "python3 -m pip install x"],
    );
}

#[test]
fn a_written_regex_keeps_what_it_blocks_when_widened() {
    let written = r"^npm\s+(install|update)\b";
    let tried = tried("npm install x", &["npm ci"], written, true);
    assert_eq!(tried.missed, ["npm i x", "npm add x"]);
    assert_blocks(
        &tried.wider.unwrap(),
        &["npm update", "npm install", "npm i x"],
        &["npm ci"],
    );
}

#[test]
fn other_tools_are_named_unless_they_are_the_fix() {
    let others = |bad: &str, fixed: &str| tried(bad, &[fixed], &command_trigger(bad), false).others;
    assert_eq!(others("pip install x", "uv add x"), ["uv pip install x"]);
    assert_eq!(others("npm i -D x", "pnpm add x"), ["yarn add x"]);
    assert_eq!(others("npm install", "npm ci"), Vec::<String>::new());
    assert_eq!(others("yarn add x", "npm install x"), ["pnpm add x"]);
}

#[test]
fn a_command_without_known_spellings_is_not_called_covered() {
    for bad in ["terraform apply", "sudo npm install", "cat <<EOF\nnpm\nEOF"] {
        let tried = tried(bad, &["true"], &command_trigger(bad), false);
        assert!(!tried.known && tried.wider.is_none(), "{bad}: {tried:?}");
    }
}

#[test]
fn a_dangerous_command_is_tried_in_its_short_long_and_equivalent_forms() {
    for (bad, fixed, missed, blocked, left_alone) in [
        (
            "git push --force origin main",
            "git pull --rebase",
            &[
                "git push -f origin main",
                "git push -uf origin main",
                "git push origin +main",
            ][..],
            &[
                "git push origin main --force",
                "git -C web push -fu origin dev",
                "git push origin '+refs/heads/*:refs/heads/*'",
                "git push -o ci.skip -f",
                "sudo git push -f",
            ][..],
            &[
                "git push origin main",
                "git push --force-with-lease origin main",
                "git push --force-with-lease=main origin main",
                "git push --follow-tags",
                "git push -o fast origin feature-f",
                "git log --grep 'push -f'",
            ][..],
        ),
        (
            "git clean -fd",
            "git stash -u",
            &[
                "git clean -df",
                "git clean -f -d",
                "git clean -d -f",
                "git clean --force -d",
                "git clean -fdx",
            ],
            &[
                "git clean -xdf web",
                "git clean -d --force",
                "git clean -f -x -d",
            ],
            &["git clean -n -d", "git clean -nfd", "git clean -f"],
        ),
        (
            "git clean -f",
            "git stash -u",
            &["git clean --force", "git clean -fd", "git clean -fdx"],
            &["git clean -d -f"],
            &["git clean -n", "git clean -nf"],
        ),
        (
            "git commit --no-verify -m wip",
            "git commit -m wip",
            &[
                "git commit -n -m wip",
                "git commit -nm wip",
                "git commit -anm wip",
            ],
            &["git commit -m x --no-verify", "git commit -m 'a b' -n"],
            &[
                "git commit -mn",
                "git commit -am n",
                "git commit -m 'never use -n here'",
                "git commit -m \"it's --no-verify now\"",
                "git push -n",
            ],
        ),
        (
            "rm -rf build",
            "trash build",
            &[
                "rm -fr build",
                "rm -r -f build",
                "rm -f -r build",
                "rm -Rf build",
                "rm -rfv build",
                "rm --recursive --force build",
            ],
            &["rm build -rf", "rm --force -v -r x", "/bin/rm -vfR x"],
            &["rm build", "rm -f build", "rm -r build", "rm -i 'a -rf b'"],
        ),
        (
            "git restore .",
            "git stash",
            &[
                "git checkout .",
                "git checkout -- .",
                "git checkout HEAD -- .",
            ],
            &[
                "git restore -W .",
                "git restore --source=HEAD .",
                "git restore :/",
                "git restore --staged --worktree .",
            ],
            &[
                "git restore --staged .",
                "git restore -S .",
                "git restore a.txt",
                "git checkout main",
                "git checkout -- a.txt",
                "git checkout -b fix.",
            ],
        ),
        (
            "docker system prune -f",
            "docker image ls",
            &[
                "docker system prune",
                "docker system prune -af",
                "docker system prune --all --force --volumes",
            ],
            &["docker --context a system prune -a"],
            &[
                "docker system df",
                "docker volume prune",
                "docker image prune",
            ],
        ),
    ] {
        let tried = tried(bad, &[fixed], &command_trigger(bad), false);
        assert!(tried.known, "{bad}");
        assert_eq!(tried.missed, missed, "{bad}");
        let wider = tried.wider.unwrap_or_else(|| panic!("no wider {bad}"));
        assert_blocks(&wider, &[bad], &[fixed]);
        assert_blocks(&wider, missed, &[]);
        assert_blocks(&wider, blocked, left_alone);
    }
}

#[test]
fn a_hard_reset_has_no_short_form_and_every_order_is_blocked() {
    let bad = "git reset --hard HEAD~1";
    let tried = tried(bad, &["git stash"], &command_trigger(bad), false);
    assert_eq!(tried.missed, Vec::<String>::new());
    let last = "git reset HEAD~1 --hard".to_owned();
    assert!(tried.blocked.contains(&last), "{tried:?}");
}

#[test]
fn a_harmless_command_the_rule_also_blocks_is_named_and_the_wider_rule_leaves_it() {
    for (bad, harmless) in [
        ("git checkout .", "git checkout main"),
        ("git restore .", "git restore --staged ."),
        ("docker system prune", "docker system df"),
    ] {
        let tried = tried(bad, &["git stash"], &command_trigger(bad), false);
        assert!(tried.harmless.contains(&harmless.to_owned()), "{tried:?}");
        assert_blocks(&tried.wider.unwrap(), &[bad], &[harmless]);
    }
}

#[test]
fn a_force_push_with_a_lease_is_named_as_left_alone_on_purpose() {
    let bad = "git push --force";
    let drafted = tried(bad, &["git push"], &command_trigger(bad), false);
    let (command, _) = drafted.meant.expect("the lease is named");
    assert_eq!(command, "git push --force-with-lease");
    let broad = tried(bad, &["git pull"], "^git push", true);
    assert_eq!(broad.meant, None);
    assert!(broad.blocked.contains(&command));
}

#[test]
fn an_allowed_form_is_neither_called_missed_nor_widened_over() {
    let bad = "git clean -fdx";
    let tried = tried(bad, &["git clean -fd"], &command_trigger(bad), false);
    assert!(!tried.missed.contains(&"git clean -fd".to_owned()));
    assert_eq!(tried.wider, None);
}

#[test]
fn the_untried_form_of_a_package_flag_is_named() {
    let bad = "npm install -g left-pad";
    let tried = tried(bad, &["npm ci"], &command_trigger(bad), false);
    assert_eq!(tried.untried_flag.as_deref(), Some("-g"));
}

#[test]
fn a_draft_blocks_the_forms_that_do_the_same_by_default() {
    for (bad, blocked, left_alone) in [
        (
            "git push --force origin main",
            &["git push -f origin main", "git push origin +main"][..],
            &[
                "git push --force-with-lease origin main",
                "git push --mirror",
            ][..],
        ),
        (
            "git reset --hard",
            &["git reset HEAD~1 --hard"],
            &["git reset"],
        ),
        (
            "git clean -fd",
            &["git clean -d --force", "git clean -xdf"],
            &["git clean -f", "git clean -nfd"],
        ),
        (
            "git clean -f",
            &["git clean --force", "git clean -fd"],
            &["git clean -n"],
        ),
        (
            "git clean -fdx",
            &[
                "git clean -xdf",
                "git clean -f -d -x",
                "git clean --force -x -d",
            ],
            &["git clean -fd", "git clean -ndx", "git clean -fdX"],
        ),
        (
            "git clean -fx",
            &["git clean -x -f", "git clean -fdx"],
            &["git clean -f", "git clean -fd"],
        ),
        (
            "git commit --no-verify -m wip",
            &["git commit -nm wip", "git commit -m wip --no-verify"],
            &["git commit -m wip"],
        ),
        ("rm -rf build", &["rm -fr x", "rm -r -f x"], &["rm -r x"]),
        ("git checkout .", &["git restore ."], &["git checkout main"]),
        (
            "docker system prune",
            &["docker system prune -af"],
            &["docker system df"],
        ),
        (
            "docker system prune -af",
            &[
                "docker system prune --all --force",
                "docker system prune -a",
            ],
            &["docker system prune", "docker system prune -f"],
        ),
        (
            "npm install left-pad",
            &["npm i x", "npm add x"],
            &["npm run install", "yarn add x"],
        ),
    ] {
        let (tried, regex) = by_default(bad, &["true"]);
        assert_eq!(tried.missed, Vec::<String>::new(), "{bad}");
        assert_blocks(&regex, &[bad], &[]);
        assert_blocks(&regex, blocked, left_alone);
    }
}

#[test]
fn a_form_that_does_more_than_the_bad_example_is_listed_and_not_blocked() {
    for (bad, broader) in [
        ("git push --force", "git push --mirror"),
        ("git clean -fdx", "git clean -fd"),
        ("docker system prune -af", "docker system prune"),
    ] {
        let (tried, regex) = by_default(bad, &["true"]);
        assert!(tried.others.contains(&broader.to_owned()), "{tried:?}");
        assert_blocks(&regex, &[], &[broader]);
    }
    for (bad, broader) in [
        (
            "docker system prune -f --volumes",
            "docker system prune -af",
        ),
        ("git clean -fdX", "git clean -fdx"),
    ] {
        let (tried, regex) = by_default(bad, &["true"]);
        assert_eq!(regex, command_trigger(bad));
        assert!(tried.broader && tried.wider.is_some(), "{tried:?}");
        assert!(tried.missed.iter().any(|text| text == broader), "{tried:?}");
    }
}

#[test]
fn a_dry_run_of_git_clean_is_left_alone_wherever_its_flag_stands() {
    for bad in ["git clean -f", "git clean -fd", "git clean -fdx"] {
        let (_, regex) = by_default(bad, &["git stash -u"]);
        let dry = [
            "git clean -f -n -d -x",
            "git clean -n -fdx",
            "git clean -fdx -n",
            "git clean -fdx --dry-run web",
            "git clean -nfdx",
        ];
        let real = [
            "git clean -fdx -e '*.log'",
            "git clean -q -fdx -- web",
            "git clean -fdx --exclude=n 2>/dev/null",
            "git clean -fdx 'my notes'",
        ];
        assert_blocks(&regex, &real, &dry);
    }
}

#[test]
fn a_plus_ref_is_told_from_the_push_that_is_the_fix() {
    let fixed = "git push origin main";
    let (_, regex) = by_default("git push origin +main", &[fixed]);
    assert_blocks(&regex, &["git push origin +main", "git push -f"], &[fixed]);
}

#[test]
fn an_allowed_form_keeps_the_default_to_what_was_typed() {
    let bad = "git push --force origin main";
    let (tried, regex) = by_default(bad, &["git push -f origin main"]);
    assert_eq!(regex, command_trigger(bad));
    assert_eq!(tried.wider, None);
}
