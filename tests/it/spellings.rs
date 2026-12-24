use oncebitten::shell;
use oncebitten::spellings::{try_on, Drafted, Tried};
use oncebitten::triage::draft::{command_trigger, default_trigger, trigger_for, unsure};
use regex::Regex;

fn tried(bad: &str, allowed: &[&str], regex: &str, written: bool) -> Tried {
    try_on(&Drafted {
        sentence: "",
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
        sentence: "",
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
    ] {
        let tried = tried(bad, &["git stash"], &command_trigger(bad), false);
        assert!(tried.harmless.contains(&harmless.to_owned()), "{tried:?}");
        assert_blocks(&tried.wider.unwrap(), &[bad], &[harmless]);
    }
    let bad = "docker system prune";
    assert_blocks(&command_trigger(bad), &[bad], &["docker system df"]);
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

#[test]
fn a_rule_a_newcomer_writes_blocks_what_does_the_same_and_no_neighbour() {
    for (sentence, bad, fixed, blocked, left_alone) in [
        (
            "Never git add everything",
            "git add .",
            "git add src/main.rs",
            &[
                "git stage .",
                "git add *",
                "git add '*'",
                "git add $PWD",
                "git add \"${PWD}\"",
                "git add \"$(pwd)\"",
                "git add `pwd`",
                "git add :/",
                "git add -vA",
                "git add --no-ignore-removal",
                "git add src . 2>&1",
            ][..],
            &[
                "git add '*.rs'",
                "git add src/*",
                "git add $PWD/a.rs",
                "git add -u",
                "git add -n .",
                "git add . --dry-run",
                "git add -p .",
                "git add .gitignore",
                "git commit -m 'git add .'",
                "echo git add .",
            ][..],
        ),
        (
            "Never run npm install",
            "npm install left-pad",
            "pnpm add left-pad",
            &["npm in x", "npm ins x", "npm it", "npm install-test x"],
            &["npm ci", "npm init", "npm view install", "npm run install"],
        ),
        (
            "Never run yarn add",
            "yarn add lodash",
            "pnpm add lodash",
            &["yarn global add x"],
            &["yarn global list", "yarn run add"],
        ),
        (
            "Never run pip install",
            "pip install requests",
            "uv add requests",
            &["py -m pip install x", "uv run pip install x"],
            &["uv run pytest", "uv add x", "pip list"],
        ),
        (
            "Never edit .env",
            "sed -i s/a/b/ .env",
            "cat .env",
            &[
                "echo A=1 >> .env",
                "echo A=1 | tee -a web/.env",
                "cp x .env",
                "vim .env",
                "cat a b > .env",
                "perl -i.bak -pe s/a/b/ .env",
                "perl -0pi -e s/a/b/ .env",
            ],
            &[
                "sed -i s/a/b/ README.md",
                "sed -i s/.env/x/ README.md",
                "sed -n 1p .env",
                "perl -Mstrict -ne print .env",
                "perl -lne print .env",
                "sed -i s/a/b/ .env.example",
                "cp .env x",
                "cat .env > x",
                "echo 'x > .env'",
            ],
        ),
        (
            "Never use sed -i",
            "sed -i s/a/b/ .env",
            "cat .env",
            &["sed -i s/a/b/ README.md"],
            &["echo A=1 >> .env"],
        ),
        (
            "Never git checkout .",
            "git checkout .",
            "git stash",
            &[
                "git checkout *",
                "git checkout -- '*'",
                "git restore $PWD",
                "git checkout -q -- \"$(pwd)\"",
            ],
            &[
                "git checkout -p .",
                "git checkout -b fix.",
                "git checkout -- '*.rs'",
                "git restore src/*",
            ],
        ),
        (
            "Never use --no-verify",
            "git commit --no-verify -m wip",
            "git commit -m wip",
            &["git commit --no-verif -m wip"],
            &[
                "git commit --no-verbose",
                "git commit -m 'never use --no-verify'",
            ],
        ),
        (
            "Never chmod 777",
            "chmod 777 run.sh",
            "chmod 755 run.sh",
            &[
                "chmod -R 777 .",
                "chmod 0777 a",
                "chmod a+rwx a",
                "chmod ugo=rwx a",
            ],
            &[
                "chmod -R 755 .",
                "chmod +x a",
                "chmod u+rwx a",
                "chmod 644 777",
                "chmod +rwx a",
            ],
        ),
        (
            "Never use `systemctl --user restart X`",
            "systemctl --user restart X",
            "systemctl --user status X",
            &[
                "systemctl --user restart other",
                "systemctl restart --user X",
                "systemctl --user --no-block restart X",
            ],
            &[
                "systemctl --user show X",
                "systemctl --user is-active X",
                "systemctl --user status restart",
                "systemctl status X",
            ],
        ),
        (
            "Never push main",
            "git push origin main",
            "git push origin feature/x",
            &[
                "git push -u origin main",
                "git push origin HEAD:main",
                "git push origin +dev:refs/heads/main",
                "git push origin --delete main",
                "git -C web push upstream main --tags",
                "git push origin main 2>&1",
            ],
            &[
                "git push",
                "git push origin feature/main-menu",
                "git push origin main:dev",
                "git push origin main-2",
                "git push --dry-run origin main",
                "git push -n origin main",
                "git fetch origin main",
                "git commit -m 'git push origin main'",
            ],
        ),
        (
            "Never run npm run deploy",
            "npm run deploy",
            "npm run build",
            &["npm run-script deploy", "npm run deploy -- --prod"],
            &["npm run deploy:dry", "npm run test deploy"],
        ),
        (
            "Never merge a pull request yourself",
            "gh pr merge 12",
            "gh pr view 12",
            &["gh -R a/b pr merge", "gh pr merge --squash 3"],
            &["gh pr list", "gh pr view merge"],
        ),
        (
            "Never delete the prod namespace",
            "kubectl delete ns prod",
            "kubectl get ns",
            &["kubectl --context a delete namespace prod --wait=false"],
            &["kubectl delete ns dev", "kubectl get ns prod"],
        ),
        (
            "Never restart nginx",
            "sudo systemctl restart nginx",
            "systemctl status nginx",
            &["systemctl restart nginx"],
            &["systemctl restart postgres"],
        ),
        (
            "Never run make deploy",
            "make -j4 deploy",
            "make test",
            &["make deploy"],
            &["make -j4 test", "make -j4"],
        ),
    ] {
        let regex = trigger_for(sentence, bad, &[fixed]);
        assert_blocks(&regex, &[bad], &[fixed]);
        assert_blocks(&regex, blocked, left_alone);
    }
}

#[test]
fn a_word_the_allowed_example_lacks_tells_the_commands_apart() {
    for (bad, allowed, blocked, left_alone) in [
        (
            "npm install left-pad",
            "npm install zod",
            &["npm install -D left-pad"][..],
            &["npm install x"][..],
        ),
        (
            "docker run -it --privileged a",
            "docker run -it a",
            &["docker run --privileged -it b"],
            &["docker run -it --rm b"],
        ),
        (
            "cargo publish",
            "cargo publish --dry-run",
            &["cargo +nightly publish"],
            &["cargo publish --dry-run -p a"],
        ),
    ] {
        let regex = default_trigger(bad, &[allowed]);
        assert_blocks(&regex, &[bad], &[allowed]);
        assert_blocks(&regex, blocked, left_alone);
    }
}

#[test]
fn a_command_to_a_similar_end_is_named_with_the_difference() {
    let related = |bad: &str| {
        let tried = by_default(bad, &["true"]).0.related.into_iter();
        tried
            .map(|(form, why)| format!("{form}: {why}"))
            .collect::<Vec<_>>()
    };
    for (bad, line) in [
        (
            "git add .",
            "git add -u: it stages only files git already tracks",
        ),
        (
            "git add -A",
            "git commit -a: it stages only files git already tracks",
        ),
        ("npm i x", "npm ci: it installs what the lockfile says"),
        (
            "rm -rf build",
            "rm -r build: it asks before it deletes a protected file",
        ),
        ("chmod 777 a", "chmod +rwx run.sh: the umask still applies"),
        (
            "terraform apply",
            "tofu apply: another tool: needs a rule of its own",
        ),
        (
            "systemctl --user restart a",
            "systemctl --user stop a: another command: needs a rule of its own",
        ),
    ] {
        assert!(
            related(bad).contains(&line.to_owned()),
            "{:?}",
            related(bad)
        );
    }
    assert_eq!(related("git add a.rs"), Vec::<String>::new());
}

#[test]
fn a_program_behind_a_runner_is_part_of_the_rule() {
    for (bad, blocked, left_alone) in [
        (
            "uv run pytest",
            &["uv run --frozen pytest -q", "uv run --with x pytest"][..],
            &["uv run mypy", "uv run", "uv run ruff check pytest"][..],
        ),
        (
            "uv run --with x pytest",
            &["uv run pytest"],
            &["uv run mypy"],
        ),
        (
            "uv run python -m pytest",
            &["uv run --frozen python -m pytest -q"],
            &["uv run python x.py", "uv run python -m mypy"],
        ),
        (
            "poetry run pytest",
            &["poetry run pytest -q"],
            &["poetry run mypy", "poetry install"],
        ),
        (
            "bundle exec rspec",
            &["bundle exec rspec a"],
            &["bundle exec rubocop"],
        ),
        (
            "pnpm exec eslint",
            &["pnpm exec eslint ."],
            &["pnpm exec tsc"],
        ),
        ("npx eslint .", &["npx eslint src"], &["npx prettier ."]),
        ("npm run lint", &["npm run lint"], &["npm run build"]),
        (
            "npm exec -- jest",
            &["npm exec -- jest a", "npm exec jest", "npx jest"],
            &["npm exec -- tsc", "npx tsc"],
        ),
        (
            "npm exec --yes -- jest",
            &["npm exec --yes -- jest a"],
            &["npm exec --yes -- tsc"],
        ),
        (
            "python -m pytest",
            &["python -m pytest -q"],
            &["python -m mypy"],
        ),
        ("make test", &["make -j4 test"], &["make lint"]),
    ] {
        assert_blocks(&trigger_for("Never do that", bad, &[]), &[bad], &[]);
        assert_blocks(&trigger_for("Never do that", bad, &[]), blocked, left_alone);
    }
}

#[test]
fn an_option_with_a_value_behind_a_runner_is_not_the_program() {
    // Each option stands in the runner's own help: the program without it, and another with it.
    for (start, option) in [
        ("bundle exec", "--gemfile x"),
        ("bundle exec", "--retry 3"),
        ("hatch run", "+py=3.12"),
        ("mise exec", "node@20 --"),
        ("mise exec", "-C web node@20 python@3.12 --"),
        ("mise x", "node --"),
        ("pdm run", "-p dir"),
        ("pdm run", "--venv test"),
        ("pdm run", "--env-file .env -s"),
        ("pipenv run", "--system"),
        ("pixi run", "-e dev"),
        ("pixi run", "--manifest-path a/pixi.toml --frozen"),
        ("pnpm exec", "--filter web"),
        ("pnpm exec", "-C web --"),
        ("poetry run", "-C dir"),
        ("poetry run", "--project dir -q"),
        ("rye run", "--pyproject a/pyproject.toml"),
        ("uv run", "-w x"),
        ("uv run", "--no-extra x --python=3.12 --"),
        ("yarn exec", "--cwd web"),
        ("yarn exec", "--mutex file"),
    ] {
        let bad = format!("{start} {option} jest");
        assert_eq!(unsure(&bad), None, "{bad}");
        let plain = if start.starts_with("mise") {
            format!("{start} -- ")
        } else {
            format!("{start} ")
        };
        assert_blocks(
            &trigger_for("Never do that", &bad, &[]),
            &[&bad, &format!("{bad} a"), &format!("{plain}jest a")],
            &[
                &format!("{start} {option} tsc"),
                &format!("{start} {option} tsc jest"),
                &format!("{plain}tsc"),
                &format!("{plain}tsc -- jest"),
            ],
        );
    }
    for (start, option) in [
        ("hatch", "-e dev"),
        ("pipenv", "--python 3.12"),
        ("pdm", "-c a.toml"),
        ("rye", "--env-file .env"),
    ] {
        let bad = format!("{start} {option} run jest");
        assert_blocks(
            &trigger_for("Never do that", &bad, &[]),
            &[&bad, &format!("{start} run jest")],
            &[
                &format!("{start} {option} run tsc"),
                &format!("{start} run tsc"),
            ],
        );
    }
}

#[test]
fn an_unknown_option_before_the_program_is_said() {
    for (bad, program) in [
        ("bundle exec --odd x rake", "x"),
        ("bundle exec --odd x -- rake", "rake"),
        ("mise exec jest", "jest"),
    ] {
        let said = unsure(bad).unwrap_or_else(|| panic!("nothing about {bad}"));
        assert!(said.contains(&format!("took `{program}`")), "{said}");
        assert_blocks(&trigger_for("Never do that", bad, &[]), &[bad], &[]);
    }
    assert_blocks(
        &trigger_for("Never do that", "bundle exec --odd x -- rake", &[]),
        &["bundle exec rake"],
        &["bundle exec --odd x -- rspec", "bundle exec x"],
    );
    for bad in [
        "bundle exec --odd -- rake",
        "bundle exec --odd=x rake",
        "bundle exec rake --odd x",
        "git --odd x",
    ] {
        assert_eq!(unsure(bad), None, "{bad}");
    }
}

#[test]
fn a_sentence_about_the_whole_program_needs_no_flag_of_the_example() {
    for (sentence, bad, allowed, blocked, left_alone) in [
        (
            "Never run bare pytest",
            "pytest -q",
            "uv run pytest -q",
            &["pytest", "pytest tests"][..],
            &["uv run pytest"][..],
        ),
        (
            "Never use grep, use rg",
            "grep -rn foo .",
            "rg foo",
            &["grep foo a"],
            &["rg grep"],
        ),
        (
            "Never use kill to stop the server",
            "kill -9 1",
            "systemctl stop a",
            &["kill -9 2"],
            &["kill 1"],
        ),
        (
            "Never use kill",
            "kill -9 1",
            "kill 1",
            &["kill -9 2"],
            &["kill 1"],
        ),
        (
            "Never run pytest, -x hangs",
            "pytest -x",
            "uv run pytest",
            &["pytest -x a"],
            &["pytest"],
        ),
        (
            "Never run pytest -x",
            "pytest -x",
            "uv run pytest",
            &["pytest -x a"],
            &["pytest"],
        ),
    ] {
        let regex = trigger_for(sentence, bad, &[allowed]);
        assert_blocks(&regex, &[bad], &[allowed]);
        assert_blocks(&regex, blocked, left_alone);
    }
}
