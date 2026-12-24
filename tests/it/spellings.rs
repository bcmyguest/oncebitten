use oncebitten::shell;
use oncebitten::spellings::{try_on, Drafted, Tried};
use oncebitten::triage::draft::command_trigger;
use regex::Regex;

fn tried(bad: &str, allowed: &[&str], regex: &str, written: bool) -> Tried {
    try_on(&Drafted {
        regex,
        written,
        bad,
        allowed: allowed.to_vec(),
    })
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
