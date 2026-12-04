use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;

use oncebitten::needs;
use oncebitten::registry::{Layer, Resolved};
use oncebitten::rule::{load_rule, Check, Needs, Rule};
use tempfile::TempDir;

const JUDGE: &str = "id = \"py-constant-source\"\ndescription = \"Cite constants.\"\n\
status = \"active\"\nengine = \"judge\"\n\
rubric = \"A new numeric constant that sets behaviour cites where its value came from.\"\n\
files = [\"**/*.py\"]\n\n[needs]\nmodel = \"claude-p\"\n";

fn rule_dir(toml: &str) -> (TempDir, PathBuf) {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("py-constant-source");
    fs::create_dir_all(dir.join("fixtures")).unwrap();
    fs::write(dir.join("rule.toml"), toml).unwrap();
    fs::write(dir.join("fixtures/bad.py"), "TIMEOUT = 30\n").unwrap();
    fs::write(dir.join("fixtures/fixed.py"), "# SLA.\nTIMEOUT = 30\n").unwrap();
    (root, dir)
}

fn load(toml: &str) -> Rule {
    let (_root, dir) = rule_dir(toml);
    load_rule(&dir).unwrap_or_else(|error| panic!("{error:#}"))
}

fn error_of(toml: &str) -> String {
    let (_root, dir) = rule_dir(toml);
    format!("{:#}", load_rule(&dir).unwrap_err())
}

#[test]
fn judge_rule_loads_with_rubric_files_and_needs() {
    let rule = load(JUDGE);

    let Check::Judge { rubric, files } = &rule.check else {
        panic!("expected a judge check, got {:?}", rule.check);
    };
    assert_eq!(
        rubric,
        "A new numeric constant that sets behaviour cites where its value came from."
    );
    assert_eq!(files, &["**/*.py".to_owned()]);
    assert_eq!(
        rule.needs,
        Needs {
            model: Some("claude-p".to_owned()),
            network: Vec::new(),
        }
    );
}

#[test]
fn judge_rule_without_rubric_is_rejected() {
    let toml = JUDGE.replace(
        "rubric = \"A new numeric constant that sets behaviour cites where its value came from.\"\n",
        "",
    );

    assert!(error_of(&toml).contains("needs a non-empty rubric"));
}

#[test]
fn judge_rule_with_blank_rubric_is_rejected() {
    let toml = JUDGE.replace(
        "rubric = \"A new numeric constant that sets behaviour cites where its value came from.\"",
        "rubric = \"  \"",
    );

    assert!(error_of(&toml).contains("needs a non-empty rubric"));
}

#[test]
fn judge_rule_without_needs_model_is_rejected() {
    let toml = JUDGE.replace("\n[needs]\nmodel = \"claude-p\"\n", "");

    assert!(error_of(&toml).contains("needs [needs].model"));
}

#[test]
fn judge_rule_with_unknown_model_is_rejected() {
    let toml = JUDGE.replace("model = \"claude-p\"", "model = \"gpt-9\"");

    let error = error_of(&toml);
    assert!(error.contains("`gpt-9` is unknown"), "{error}");
    assert!(error.contains("claude-p"), "{error}");
}

#[test]
fn judge_rule_without_files_is_rejected() {
    let toml = JUDGE.replace("files = [\"**/*.py\"]\n", "");

    assert!(error_of(&toml).contains("needs a non-empty files"));
}

#[test]
fn judge_rule_with_invalid_files_glob_is_rejected() {
    let toml = JUDGE.replace("\"**/*.py\"", "\"[\"");

    assert!(error_of(&toml).contains("glob `[`"));
}

#[test]
fn judge_rule_in_steer_mode_is_rejected() {
    let toml = JUDGE.replace(
        "status = \"active\"\n",
        "status = \"active\"\nmode = \"steer\"\n",
    );

    assert!(error_of(&toml).contains("needs mode = \"block\""));
}

#[test]
fn rubric_and_files_are_only_for_judge_rules() {
    let toml = "id = \"py-constant-source\"\ndescription = \"Cite constants.\"\n\
status = \"active\"\nengine = \"ast-grep\"\nrubric = \"x\"\n";
    let (_root, dir) = rule_dir(toml);
    fs::write(dir.join("check.yml"), "id: x\n").unwrap();

    let error = format!("{:#}", load_rule(&dir).unwrap_err());

    assert!(error.contains("only for engine = \"judge\""), "{error}");
}

#[test]
fn needs_table_is_rejected_for_ast_grep_rules() {
    let toml = "id = \"py-constant-source\"\ndescription = \"x\"\nstatus = \"active\"\n\
engine = \"ast-grep\"\n\n[needs]\nnetwork = [\"example.invalid:443\"]\n";
    let (_root, dir) = rule_dir(toml);
    fs::write(dir.join("check.yml"), "id: x\n").unwrap();

    let error = format!("{:#}", load_rule(&dir).unwrap_err());

    assert!(error.contains("[needs] is only for"), "{error}");
}

#[test]
fn needs_network_must_be_host_and_port() {
    let toml = JUDGE.replace(
        "model = \"claude-p\"",
        "model = \"claude-p\"\nnetwork = [\"no-port\"]",
    );

    assert!(error_of(&toml).contains("must be host:port"));
}

#[test]
fn native_rule_may_declare_network_needs() {
    let toml = "id = \"py-constant-source\"\ndescription = \"Lint.\"\nstatus = \"active\"\n\
engine = \"native\"\ncommand = [\"true\"]\n\n[needs]\nnetwork = [\"example.invalid:443\"]\n";
    let (_root, dir) = rule_dir(toml);

    let rule = load_rule(&dir).unwrap_or_else(|error| panic!("{error:#}"));

    assert_eq!(rule.needs.network, vec!["example.invalid:443".to_owned()]);
    assert!(rule.needs.model.is_none());
}

#[test]
fn model_is_only_for_judge_rules() {
    let toml = "id = \"py-constant-source\"\ndescription = \"Lint.\"\nstatus = \"active\"\n\
engine = \"native\"\ncommand = [\"true\"]\n\n[needs]\nmodel = \"claude-p\"\n";
    let (_root, dir) = rule_dir(toml);

    let error = format!("{:#}", load_rule(&dir).unwrap_err());

    assert!(error.contains("[needs].model is only for"), "{error}");
}

#[test]
fn rubric_on_a_native_rule_is_rejected() {
    let toml = "id = \"py-constant-source\"\ndescription = \"Lint.\"\nstatus = \"active\"\n\
                engine = \"native\"\ncommand = [\"ruff\", \"check\"]\nrubric = \"Cite constants.\"\n";

    assert!(error_of(toml).contains("rubric is only for engine = \"judge\""));
}

fn network_rule(host: &str, layer: Layer) -> Resolved {
    let toml = format!(
        "id = \"py-constant-source\"\ndescription = \"Lint.\"\nstatus = \"active\"\n\
engine = \"native\"\ncommand = [\"true\"]\n\n[needs]\nnetwork = [\"{host}\"]\n"
    );
    Resolved {
        id: "py-constant-source".to_owned(),
        layer,
        rule: load(&toml),
    }
}

#[test]
fn network_need_of_a_project_rule_is_checked() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();

    let missing = needs::unmet(&network_rule(&host, Layer::Project));

    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn network_need_of_a_synced_rule_is_unmet_without_connecting() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let host = listener.local_addr().unwrap().to_string();

    let missing = needs::unmet(&network_rule(&host, Layer::Source("team".to_owned())));

    assert_eq!(
        missing,
        vec![format!(
            "network {host}: not checked for a rule from source `team`; only project and local rules may name hosts"
        )]
    );
    assert!(
        listener.accept().is_err(),
        "a synced rule opened a connection"
    );
}
