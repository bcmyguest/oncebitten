//! Codex runs a hook only once the user trusted it; doctor and setup say so.
//! The hashes come from `hooks/list` of codex app-server 0.171.0.

use std::fs;

use oncebitten::codex_trust::{describe, plugin_trusted, skipped, Skipped};

#[cfg(unix)]
use crate::support::{both, write_script, Repo};

const HOOKS: &str = r#"{"hooks":{
  "PostToolUse":[{"matcher":"apply_patch|Edit|Write|Bash","hooks":[{"type":"command","command":"'/x/oncebitten' post-edit --host codex"}]}],
  "Stop":[{"hooks":[{"type":"command","command":"a"}]}]}}"#;
const POST_EDIT_HASH: &str =
    "sha256:f4d284ea8cd66f12b929bbda72d6bc1217e427c80cf4a3769c1458df4059ea2c";

/// What `skipped` finds when `config.toml` holds `state` for the post-edit hook.
fn with_state(state: &str) -> Vec<(String, Skipped)> {
    let dir = tempfile::tempdir().unwrap();
    let hooks = dir.path().join("hooks.json");
    let config = dir.path().join("config.toml");
    fs::write(&hooks, HOOKS).unwrap();
    let key = format!("{}:post_tool_use:0:0", hooks.display());
    fs::write(&config, format!("[hooks.state.'{key}']\n{state}\n")).unwrap();
    skipped(&config, &hooks)
}

#[test]
fn a_trusted_hook_is_not_skipped_and_other_tools_hooks_are_left_out() {
    assert_eq!(
        with_state(&format!("trusted_hash = \"{POST_EDIT_HASH}\"")),
        []
    );
}

#[test]
fn an_untrusted_a_changed_and_a_disabled_hook_are_told_apart() {
    let one = |why| vec![("PostToolUse".to_owned(), why)];
    assert_eq!(with_state(""), one(Skipped::New));
    assert_eq!(
        with_state("trusted_hash = \"sha256:0\""),
        one(Skipped::Changed)
    );
    assert_eq!(
        with_state(&format!(
            "enabled = false\ntrusted_hash = \"{POST_EDIT_HASH}\""
        )),
        one(Skipped::Off)
    );
}

#[test]
fn events_are_grouped_by_reason() {
    let found = [
        ("Stop", Skipped::New),
        ("A", Skipped::Changed),
        ("Stop", Skipped::New),
    ]
    .map(|(event, why)| (event.to_owned(), why));
    assert_eq!(
        describe(&found),
        "Stop (not trusted yet); A (changed since you trusted it)"
    );
}

#[test]
fn a_plugin_counts_as_trusted_once_one_of_its_hooks_is() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    assert!(!plugin_trusted(&config, "oncebitten@"));
    fs::write(
        &config,
        "[hooks.state.\"oncebitten@oncebitten:hooks/hooks.json:stop:0:0\"]\ntrusted_hash = \"x\"\n",
    )
    .unwrap();
    assert!(plugin_trusted(&config, "oncebitten@"));
}

#[cfg(unix)]
#[test]
fn setup_and_doctor_name_the_trust_step() {
    let repo = Repo::new();
    let bin = repo.root.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_script(&bin.join("codex"), "exit 0");
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let vars = [("PATH", path.as_str())];

    let setup = both(&repo.run(&["setup", "--yes", "--host", "codex"], &vars));
    assert!(
        setup.contains("no rule acts in Codex until you trust its hooks"),
        "{setup}"
    );
    let doctor = both(&repo.run(&["doctor"], &vars));
    assert!(
        doctor.contains("warn  hook trust codex: Codex skips"),
        "{doctor}"
    );
    assert!(doctor.contains("not trusted yet"), "{doctor}");
}
