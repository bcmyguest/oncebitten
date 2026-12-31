//! `gate --format sarif`: the gate's decisions as one SARIF 2.1.0 log with a
//! single run. See docs/gate.md "Machine-readable output".

use std::path::Path;

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::Serialize;

use crate::engine::Outcome;
use crate::exceptions;
use crate::gate::{self, Report, Stage};
use crate::gate_json::{self, RangeView};
use crate::ignores;

pub const SCHEMA: &str =
    "https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json";
pub const SARIF_VERSION: &str = "2.1.0";
/// The SARIF base id for the repository root that every result uri is relative to.
pub const SRCROOT: &str = "%SRCROOT%";
/// RFC 3986 unreserved characters stay literal in a path segment; every other byte is encoded.
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Serialize)]
pub struct Log {
    #[serde(rename = "$schema")]
    schema: &'static str,
    version: &'static str,
    runs: Vec<Run>,
}

#[derive(Serialize)]
struct Run {
    tool: Tool,
    results: Vec<SarifResult>,
    invocations: Vec<Invocation>,
    properties: Properties,
}

#[derive(Serialize)]
struct Tool {
    driver: Driver,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Driver {
    name: &'static str,
    version: &'static str,
    information_uri: &'static str,
    rules: Vec<RuleRef>,
}

#[derive(Serialize)]
struct RuleRef {
    id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifResult {
    rule_id: String,
    level: &'static str,
    message: Message,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    locations: Vec<Location>,
}

#[derive(Serialize)]
struct Message {
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Location {
    physical_location: PhysicalLocation,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PhysicalLocation {
    artifact_location: ArtifactLocation,
    #[serde(skip_serializing_if = "Option::is_none")]
    region: Option<Region>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactLocation {
    uri: String,
    uri_base_id: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Region {
    start_line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    snippet: Option<Message>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Invocation {
    exit_code: i32,
    execution_successful: bool,
    tool_execution_notifications: Vec<Notification>,
    tool_configuration_notifications: Vec<Notification>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Notification {
    level: &'static str,
    message: Message,
    #[serde(skip_serializing_if = "Option::is_none")]
    associated_rule: Option<RuleRef>,
}

#[derive(Serialize)]
struct Properties {
    stage: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    range: Option<RangeView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    known: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    excepted: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ignored: Option<usize>,
}

pub fn report(report: &Report, stage: Stage) -> Log {
    let mut rules: Vec<RuleRef> = report
        .checked
        .iter()
        .map(|item| RuleRef {
            id: item.id.clone(),
        })
        .collect();
    for id in report
        .proofs
        .iter()
        .map(|(id, _)| id)
        .chain(report.skipped.iter().map(|(id, _)| id))
    {
        if !rules.iter().any(|rule| rule.id == *id) {
            rules.push(RuleRef { id: id.clone() });
        }
    }
    let level = |id: &str| match report.warn_only.contains(id) {
        true => "warning",
        false => "error",
    };
    let mut results = Vec::new();
    let mut execution = Vec::new();
    for item in &report.checked {
        match &item.outcome {
            Outcome::Fired(findings) => results.extend(findings.iter().map(|finding| {
                SarifResult {
                    rule_id: item.id.clone(),
                    level: level(&item.id),
                    message: text(&finding.message),
                    locations: finding
                        .path
                        .iter()
                        .map(|path| Location {
                            physical_location: PhysicalLocation {
                                artifact_location: ArtifactLocation {
                                    uri: uri(path),
                                    uri_base_id: SRCROOT,
                                },
                                region: finding.line.map(|line| Region {
                                    start_line: line,
                                    snippet: finding.text.as_deref().map(text),
                                }),
                            },
                        })
                        .collect(),
                }
            })),
            Outcome::CouldNotRun(reason) => {
                execution.push(notification(level(&item.id), reason, &item.id))
            }
            Outcome::Clean => {}
        }
    }
    let successful = !report.checked.iter().any(|item| {
        matches!(item.outcome, Outcome::CouldNotRun(_)) && !report.warn_only.contains(&item.id)
    });
    execution.extend(
        report
            .skipped
            .iter()
            .map(|(id, reason)| notification("warning", &gate::skip_warning(id, reason), id)),
    );
    let ignored = ignores::describe(&report.ignores);
    execution.extend(
        report
            .warnings
            .iter()
            .chain(&ignored)
            .map(|warning| Notification {
                level: "warning",
                message: text(warning),
                associated_rule: None,
            }),
    );
    execution.extend(report.changes.iter().map(|change| Notification {
        level: "note",
        message: text(&gate::change_note(stage, change)),
        associated_rule: None,
    }));
    let configuration = report
        .proofs
        .iter()
        .map(|(id, validity)| {
            let level = report.proof_level(stage, id);
            notification(level, &gate::describe(id, validity), id)
        })
        .chain(report.expired.iter().map(|exception| Notification {
            level: "warning",
            message: text(&format!(
                "expired exception: {}",
                exceptions::describe(exception)
            )),
            associated_rule: None,
        }))
        .collect();
    log(
        rules,
        results,
        Invocation {
            exit_code: report.exit_code(stage),
            execution_successful: successful,
            tool_execution_notifications: execution,
            tool_configuration_notifications: configuration,
        },
        Properties {
            stage: gate_json::stage_name(stage),
            range: Some(gate_json::range(&report.range)),
            known: Some(report.known),
            excepted: Some(report.excepted),
            ignored: Some(ignores::hidden(&report.ignores)),
        },
    )
}

pub fn failure(stage: Stage, exit_code: i32, errors: &[String]) -> Log {
    log(
        Vec::new(),
        Vec::new(),
        Invocation {
            exit_code,
            execution_successful: false,
            tool_execution_notifications: errors
                .iter()
                .map(|error| Notification {
                    level: "error",
                    message: text(error),
                    associated_rule: None,
                })
                .collect(),
            tool_configuration_notifications: Vec::new(),
        },
        Properties {
            stage: gate_json::stage_name(stage),
            range: None,
            known: None,
            excepted: None,
            ignored: None,
        },
    )
}

fn log(
    rules: Vec<RuleRef>,
    results: Vec<SarifResult>,
    invocation: Invocation,
    properties: Properties,
) -> Log {
    Log {
        schema: SCHEMA,
        version: SARIF_VERSION,
        runs: vec![Run {
            tool: Tool {
                driver: Driver {
                    name: env!("CARGO_PKG_NAME"),
                    version: env!("CARGO_PKG_VERSION"),
                    information_uri: env!("CARGO_PKG_REPOSITORY"),
                    rules,
                },
            },
            results,
            invocations: vec![invocation],
            properties,
        }],
    }
}

fn text(text: &str) -> Message {
    Message {
        text: text.to_owned(),
    }
}

fn notification(level: &'static str, message: &str, rule: &str) -> Notification {
    Notification {
        level,
        message: text(message),
        associated_rule: Some(RuleRef {
            id: rule.to_owned(),
        }),
    }
}

/// A relative URI reference for a repo-relative `/`-separated path, each segment percent-encoded.
pub fn uri(path: &Path) -> String {
    path.to_string_lossy()
        .split('/')
        .map(|segment| utf8_percent_encode(segment, SEGMENT).to_string())
        .collect::<Vec<_>>()
        .join("/")
}
