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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub path: Option<PathBuf>,
    pub line: Option<usize>,
    pub message: String,
    /// The matched source text, when the engine knows it (ast-grep only).
    pub text: Option<String>,
}
