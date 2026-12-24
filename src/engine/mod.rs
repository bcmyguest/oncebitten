use std::path::PathBuf;

pub mod astgrep;
pub mod decide;
pub mod diff;
pub mod judge;
pub mod native;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Fired(Vec<Finding>),
    Clean,
    CouldNotRun(String),
}

impl Outcome {
    /// The same outcome, with `sentence` in each finding that has no message.
    pub fn or_message(mut self, sentence: &str) -> Self {
        if let Outcome::Fired(findings) = &mut self {
            for finding in findings {
                if finding.message.trim().is_empty() {
                    finding.message = sentence.trim().to_owned();
                }
            }
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub path: Option<PathBuf>,
    pub line: Option<usize>,
    pub message: String,
    /// The matched source text, when the engine knows it (ast-grep only).
    pub text: Option<String>,
}
