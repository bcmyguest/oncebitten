use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use oncebitten::config::Judge;
use oncebitten::engine::decide::{self, FIRE_PROBABILITY};
use oncebitten::engine::judge::{judge_sources, NewLine, Source};
use oncebitten::engine::Outcome;
use oncebitten::precision::{self, Answered, Case, Scores};
use oncebitten::proof::dir_hash;
use oncebitten::rule::{load_rule, Rule};
use tempfile::TempDir;

const RULE: &str = "id = \"py-constant-source\"\ndescription = \"Cite constants.\"\n\
status = \"active\"\nengine = \"judge\"\n\
rubric = \"A new numeric constant that sets behaviour cites where its value came from.\"\n\
files = [\"**/*.py\"]\nbad_lines = [2]\n\n[needs]\nmodel = \"hs-decide\"\n";

fn line(number: usize, text: &str, added: bool) -> NewLine {
    NewLine {
        number,
        text: text.to_owned(),
        added,
    }
}

fn source() -> Source {
    Source {
        path: "src/app.py".to_owned(),
        lines: vec![
            line(1, "import os", false),
            line(2, "TIMEOUT = 30", true),
            line(3, "", true),
            line(4, "x", true),
            line(5, "RETRIES = 3", true),
        ],
    }
}

fn answered(path: &str, should_fire: bool, expected: &[usize], fired: &[usize]) -> Answered {
    Answered {
        case: Case {
            path: path.to_owned(),
            should_fire,
            expected_lines: expected.to_vec(),
        },
        fired_lines: fired.to_vec(),
    }
}

fn rule_dir() -> (TempDir, PathBuf) {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("py-constant-source");
    fs::create_dir_all(dir.join("fixtures")).unwrap();
    fs::create_dir_all(dir.join("corpus")).unwrap();
    fs::write(dir.join("rule.toml"), RULE).unwrap();
    fs::write(dir.join("fixtures/bad.py"), "import os\nTIMEOUT = 30\n").unwrap();
    fs::write(
        dir.join("fixtures/fixed.py"),
        "import os\nTIMEOUT = 30  # SLA, OPS-412\n",
    )
    .unwrap();
    fs::write(dir.join("corpus/b.py"), "NAME = \"x\"\n").unwrap();
    fs::write(dir.join("corpus/a.py"), "def f():\n    return 1\n").unwrap();
    (root, dir)
}

fn load(dir: &Path) -> Rule {
    load_rule(dir).unwrap()
}

/// Answers each `/v1/systemone` request with `noul` = `probability` for every
/// question, and sends each request's path and body back on the channel.
fn fake_decide(probability: f64) -> (String, mpsc::Receiver<(String, serde_json::Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            // The reachability check connects and closes without a request.
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap();
                    }
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let answers: serde_json::Map<String, serde_json::Value> = request["questions"]
                .as_object()
                .unwrap()
                .keys()
                .map(|key| {
                    (
                        key.clone(),
                        serde_json::json!({"type": "noul", "noul": probability}),
                    )
                })
                .collect();
            let reply =
                serde_json::json!({"model": "hs-decide-1-flash", "answers": answers}).to_string();
            let path = request_line
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            sender.send((path, request)).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    (url, receiver)
}

#[test]
fn score_counts_cases_and_lines() {
    let scores = precision::score(&[
        answered("fixtures/bad.py", true, &[5, 6], &[4, 6]),
        answered("fixtures/fixed.py", false, &[], &[8]),
        answered("corpus/a.py", false, &[], &[]),
        answered("corpus/b.py", false, &[], &[1]),
    ]);

    assert_eq!(
        scores,
        Scores {
            cases: 4,
            true_positives: 1,
            false_positives: 2,
            false_negatives: 0,
            precision: Some(1.0 / 3.0),
            recall: Some(1.0),
            line_accuracy: Some(0.5),
        }
    );
}

#[test]
fn a_rule_that_never_fires_has_no_precision_and_fails_the_gate() {
    let scores = precision::score(&[
        answered("fixtures/bad.py", true, &[1], &[]),
        answered("fixtures/fixed.py", false, &[], &[]),
    ]);

    assert_eq!(scores.precision, None);
    assert_eq!(scores.recall, Some(0.0));
    assert_eq!(scores.line_accuracy, None);
    assert!(!precision::passes(&scores, 0));
}

#[test]
fn passes_compares_precision_with_the_percent_threshold() {
    let scores = precision::score(&[
        answered("fixtures/bad.py", true, &[], &[1]),
        answered("corpus/a.py", false, &[], &[1]),
    ]);

    assert!(precision::passes(&scores, 50));
    assert!(!precision::passes(&scores, 51));
}

#[test]
fn cases_are_bad_then_fixed_then_corpus_in_name_order() {
    let (_root, dir) = rule_dir();

    let cases = precision::cases(&load(&dir)).unwrap();

    let summary: Vec<(&str, bool, &[usize])> = cases
        .iter()
        .map(|case| {
            (
                case.path.as_str(),
                case.should_fire,
                case.expected_lines.as_slice(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("fixtures/bad.py", true, &[2][..]),
            ("fixtures/fixed.py", false, &[][..]),
            ("corpus/a.py", false, &[][..]),
            ("corpus/b.py", false, &[][..]),
        ]
    );
}

#[test]
fn bad_lines_is_only_for_judge_rules() {
    let (_root, dir) = rule_dir();
    fs::write(
        dir.join("rule.toml"),
        "id = \"py-constant-source\"\ndescription = \"d\"\nstatus = \"active\"\n\
         engine = \"diff\"\nwhen_changed = [\"a\"]\nrequire_changed = [\"b\"]\nbad_lines = [1]\n",
    )
    .unwrap();

    let error = format!("{:#}", load_rule(&dir).unwrap_err());

    assert!(
        error.contains("bad_lines is only for engine = \"judge\""),
        "{error}"
    );
}

#[test]
fn dir_hash_ignores_the_precision_record() {
    let (_root, dir) = rule_dir();
    let before = dir_hash(&dir).unwrap();

    fs::write(dir.join(precision::PRECISION_FILE), "{}").unwrap();

    assert_eq!(dir_hash(&dir).unwrap(), before);
}

#[test]
fn inactive_reason_names_a_missing_record_then_clears_once_one_passes() {
    let (_root, dir) = rule_dir();
    let rule = load(&dir);
    let settings = Judge::default();

    let missing = precision::inactive_reason(&rule, &settings).unwrap();
    assert!(missing.contains("no precision.json"), "{missing}");

    let scores = precision::score(&[answered("fixtures/bad.py", true, &[2], &[2])]);
    precision::write(&rule, "hs-decide", scores).unwrap();
    assert_eq!(precision::inactive_reason(&rule, &settings), None);
}

#[test]
fn a_record_from_another_backend_does_not_activate_the_rule() {
    let (_root, dir) = rule_dir();
    let rule = load(&dir);
    let scores = precision::score(&[answered("fixtures/bad.py", true, &[2], &[2])]);
    precision::write(&rule, "claude-p", scores).unwrap();

    let reason = precision::inactive_reason(&rule, &Judge::default()).unwrap();

    assert!(reason.contains("on claude-p, not"), "{reason}");
}

#[test]
fn decide_request_asks_only_about_added_lines_long_enough_to_quote() {
    let request = decide::request("rubric text", &source()).unwrap();

    let value = serde_json::to_value(&request).unwrap();
    let keys: Vec<&String> = value["questions"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["line-2", "line-5"]);
    assert_eq!(value["model"], "hs-decide-1-flash");
    assert_eq!(value["state"]["rule"], "rubric text");
    assert_eq!(value["questions"]["line-2"]["type"], "noul");
    let lines = value["state"]["lines"].as_str().unwrap();
    assert!(lines.contains("1 (context): import os"), "{lines}");
    assert!(lines.contains("2: TIMEOUT = 30"), "{lines}");
}

#[test]
fn decide_request_is_none_without_a_quotable_added_line() {
    let only_context = Source {
        path: "a.py".to_owned(),
        lines: vec![line(1, "import os", false), line(2, "x", true)],
    };

    assert!(decide::request("r", &only_context).is_none());
}

#[test]
fn decide_findings_keep_lines_at_or_above_the_threshold() {
    let body = format!(
        r#"{{"answers":{{"line-2":{{"type":"noul","noul":{FIRE_PROBABILITY}}},"line-5":{{"type":"noul","noul":0.49}}}}}}"#
    );

    let reported = decide::findings(&source(), &body).unwrap();

    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].line, 2);
    assert_eq!(reported[0].quote, "TIMEOUT = 30");
    assert_eq!(reported[0].path, "src/app.py");
}

#[test]
fn decide_findings_reject_unknown_answers_and_bad_probabilities() {
    let unknown = decide::findings(
        &source(),
        r#"{"answers":{"other":{"type":"noul","noul":0.9}}}"#,
    );
    let out_of_range = decide::findings(
        &source(),
        r#"{"answers":{"line-2":{"type":"noul","noul":1.5}}}"#,
    );
    let wrong_shape = decide::findings(&source(), r#"{"error":"boom"}"#);

    assert!(format!("{:#}", unknown.unwrap_err()).contains("unknown answer `other`"));
    assert!(format!("{:#}", out_of_range.unwrap_err()).contains("probability 1.5"));
    assert!(format!("{:#}", wrong_shape.unwrap_err()).contains("wrong shape"));
}

#[test]
fn decide_ask_posts_to_the_systemone_route() {
    let (url, requests) = fake_decide(0.9);

    let reported = decide::ask(&url, "rubric text", &[source()]).unwrap();

    let (path, request) = requests.recv().unwrap();
    assert_eq!(path, "/v1/systemone");
    assert_eq!(request["state"]["rule"], "rubric text");
    let lines: Vec<usize> = reported.iter().map(|finding| finding.line).collect();
    assert_eq!(lines, [2, 5]);
}

#[test]
fn judge_eval_prints_scores_writes_the_record_and_exits_on_the_gate() {
    let (root, dir) = rule_dir();
    let (url, _requests) = fake_decide(0.9);
    let home = root.path().join("home");
    fs::create_dir_all(&home).unwrap();

    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_oncebitten"));
    command
        .args(["judge", "eval"])
        .arg(&dir)
        .current_dir(root.path())
        .env_clear()
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("APPDATA", &home)
        .env("ONCEBITTEN_JUDGE_DECIDE_URL", &url);
    // Windows sockets need SYSTEMROOT; env_clear drops it.
    for var in ["SYSTEMROOT", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(var) {
            command.env(var, value);
        }
    }
    let output = command.output().unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(1),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(
            "py-constant-source on hs-decide: 4 cases, precision 25%, recall 100%, \
             line accuracy 50%; gate (precision >= 90%) fails"
        ),
        "{stdout}"
    );
    let record = precision::read(&load(&dir)).unwrap().unwrap();
    assert_eq!(record.backend, "hs-decide");
    assert_eq!(record.dir_sha256, dir_hash(&dir).unwrap());
}

#[test]
fn evaluate_scores_every_case_on_the_decide_backend() {
    let (_root, dir) = rule_dir();
    let rule = load(&dir);
    let (url, _requests) = fake_decide(0.9);
    let settings = Judge {
        decide_url: url,
        ..Judge::default()
    };

    let answered = precision::evaluate(&rule, "hs-decide", &settings).unwrap();
    let scores = precision::score(&answered);

    let fired: Vec<(&str, &[usize])> = answered
        .iter()
        .map(|a| (a.case.path.as_str(), a.fired_lines.as_slice()))
        .collect();
    assert_eq!(
        fired,
        vec![
            ("fixtures/bad.py", &[1, 2][..]),
            ("fixtures/fixed.py", &[1, 2][..]),
            ("corpus/a.py", &[1, 2][..]),
            ("corpus/b.py", &[1][..]),
        ]
    );
    assert_eq!(scores.precision, Some(0.25));
    assert_eq!(scores.recall, Some(1.0));
    assert_eq!(scores.line_accuracy, Some(0.5));
}

#[test]
fn a_changed_line_goes_to_the_server_without_its_token_and_keeps_its_number() {
    let (_root, dir) = rule_dir();
    let rule = load(&dir);
    let (url, requests) = fake_decide(0.9);
    let settings = Judge {
        decide_url: url,
        ..Judge::default()
    };
    let key = [
        concat!("-----BEGIN ", "PRIVATE KEY-----"),
        "Hunter2",
        concat!("-----END ", "PRIVATE KEY-----"),
    ];
    let mut source = source();
    source.lines = vec![
        line(
            1,
            &format!("KEY = '{}'", crate::support::fake_token()),
            true,
        ),
        line(2, key[0], true),
        line(3, key[1], true),
        line(4, key[2], true),
        line(5, "LIMIT = 3", true),
    ];

    let judged = judge_sources(&rule, "hs-decide", &[source], &settings);

    let (_, body) = requests.recv().unwrap();
    let body = body.to_string();
    assert!(!body.contains("Hunter2"), "{body}");
    assert!(body.contains("1: KEY = '[redacted]'"), "{body}");
    assert!(body.contains("5: LIMIT = 3"), "{body}");
    let Outcome::Fired(findings) = judged.outcome else {
        panic!("{judged:?}")
    };
    assert!(findings.iter().any(|f| f.line == Some(5)), "{findings:?}");
}
