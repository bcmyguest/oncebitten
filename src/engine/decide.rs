//! The `hs-decide` judge backend: hs-decide-1-flash answers one yes-or-no
//! question per added line, "does this line break the rubric?", with a
//! probability and no generated text. A line at or above
//! [`FIRE_PROBABILITY`] becomes a finding that quotes the whole line.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::engine::judge::{render, Reported, Source, MIN_QUOTE_CHARS};

/// Least probability of "breaks the rule" that reports a line.
pub const FIRE_PROBABILITY: f64 = 0.5;
const MODEL: &str = "hs-decide-1-flash";
const ROUTE: &str = "/v1/systemone";
const TIMEOUT: Duration = Duration::from_secs(300);
const KEY_PREFIX: &str = "line-";

#[derive(Debug, Serialize)]
pub struct Request {
    model: &'static str,
    state: State,
    questions: BTreeMap<String, Question>,
}

#[derive(Debug, Serialize)]
struct State {
    rule: String,
    lines: String,
}

#[derive(Debug, Serialize)]
struct Question {
    #[serde(rename = "type")]
    kind: &'static str,
    instructions: String,
    criteria: Criteria,
}

#[derive(Debug, Serialize)]
struct Criteria {
    #[serde(rename = "true")]
    yes: &'static str,
    #[serde(rename = "false")]
    no: &'static str,
}

#[derive(Debug, Deserialize)]
struct Response {
    answers: BTreeMap<String, Answer>,
}

#[derive(Debug, Deserialize)]
struct Answer {
    noul: f64,
}

/// The request for one changed file: the rubric and its numbered lines as
/// the state, and a question per added line long enough to ground a
/// finding. `None` when no line qualifies.
pub fn request(rubric: &str, source: &Source) -> Option<Request> {
    let questions: BTreeMap<String, Question> = source
        .lines
        .iter()
        .filter(|line| line.added && line.text.trim().chars().count() >= MIN_QUOTE_CHARS)
        .map(|line| {
            (
                format!("{KEY_PREFIX}{}", line.number),
                Question {
                    kind: "noul",
                    instructions: format!(
                        "Does line {} of `lines` of {}, `{}`, break `rule`?",
                        line.number,
                        source.path,
                        line.text.trim()
                    ),
                    criteria: Criteria {
                        yes: "the line breaks the rule",
                        no: "the line follows the rule, or the rule does not apply to it",
                    },
                },
            )
        })
        .collect();
    if questions.is_empty() {
        return None;
    }
    Some(Request {
        model: MODEL,
        state: State {
            rule: rubric.to_owned(),
            lines: render(std::slice::from_ref(source)),
        },
        questions,
    })
}

/// The findings in a `/v1/systemone` response body for `source`: each line
/// whose probability reaches [`FIRE_PROBABILITY`].
pub fn findings(source: &Source, body: &str) -> Result<Vec<Reported>> {
    let response: Response =
        serde_json::from_str(body).context("malformed hs-decide output: wrong shape")?;
    let mut reported = Vec::new();
    for (key, answer) in response.answers {
        let number: usize = key
            .strip_prefix(KEY_PREFIX)
            .and_then(|n| n.parse().ok())
            .with_context(|| format!("malformed hs-decide output: unknown answer `{key}`"))?;
        if !(0.0..=1.0).contains(&answer.noul) {
            bail!(
                "malformed hs-decide output: probability {} for `{key}`",
                answer.noul
            );
        }
        if answer.noul < FIRE_PROBABILITY {
            continue;
        }
        let line = source
            .lines
            .iter()
            .find(|line| line.number == number)
            .with_context(|| format!("malformed hs-decide output: no line {number}"))?;
        reported.push(Reported {
            path: source.path.clone(),
            line: number,
            quote: line.text.trim().to_owned(),
            why: format!(
                "hs-decide: {:.0}% that this line breaks the rule",
                answer.noul * 100.0
            ),
        });
    }
    reported.sort_by_key(|finding| finding.line);
    Ok(reported)
}

/// Asks the server at `base_url` about every source, one request per file.
pub fn ask(base_url: &str, rubric: &str, sources: &[Source]) -> Result<Vec<Reported>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false)
        .build()
        .into();
    let url = format!("{}{ROUTE}", base_url.trim_end_matches('/'));
    let mut reported = Vec::new();
    for source in sources {
        let Some(request) = request(rubric, source) else {
            continue;
        };
        let mut response = agent
            .post(&url)
            .send_json(&request)
            .with_context(|| format!("calling hs-decide at {url}"))?;
        let status = response.status();
        let body = response
            .body_mut()
            .read_to_string()
            .with_context(|| format!("reading the hs-decide answer from {url}"))?;
        if !status.is_success() {
            bail!("hs-decide at {url} answered {status}: {body}");
        }
        reported.extend(findings(source, &body)?);
    }
    Ok(reported)
}
