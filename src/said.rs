//! What the agent last said before a prompt, from the transcript its host keeps.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

/// How much of a transcript's end is searched.
pub const TAIL_BYTES: u64 = 1024 * 1024;
/// The model Claude Code names on lines it wrote itself, such as an API error.
pub(crate) const NO_MODEL: &str = "<synthetic>";

/// The agent's last visible message in the transcript a prompt payload names.
/// `None` without a transcript, and on any fault: capture goes on without it.
pub fn before(payload: &str) -> Option<String> {
    let payload: Value = serde_json::from_str(payload).ok()?;
    last(Path::new(payload["transcript_path"].as_str()?))
}

fn last(path: &Path) -> Option<String> {
    let about = path.metadata().ok()?;
    // Opening a pipe would wait for a writer.
    if !about.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let start = about.len().saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut tail).ok()?;
    tail.split(|byte| *byte == b'\n')
        .rev()
        .find_map(|line| message(&serde_json::from_slice(line).ok()?))
}

/// The text a transcript line shows as the agent's, in the format of Claude
/// Code, Codex or Cursor. Thinking, tool calls and subagents show none.
fn message(line: &Value) -> Option<String> {
    let content = match line["type"].as_str() {
        Some("assistant") => {
            let own = line["isSidechain"] != true && line["message"]["model"] != NO_MODEL;
            own.then_some(&line["message"]["content"])?
        }
        Some("response_item") => {
            let said = &line["payload"];
            (said["type"] == "message" && said["role"] == "assistant")
                .then_some(&said["content"])?
        }
        None if line["role"] == "assistant" => &line["message"]["content"],
        _ => return None,
    };
    text(content)
}

/// The text blocks of `content`, without thinking and tool calls.
pub(crate) fn text(content: &Value) -> Option<String> {
    let texts: Vec<&str> = content
        .as_array()?
        .iter()
        .filter(|block| block["type"] == "text" || block["type"] == "output_text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    let text = texts.join("\n");
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}
