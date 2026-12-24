//! `oncebitten doctor | head` closes our stdout early; `println!` panics on that.

use std::panic;

/// What a shell reports for a program that SIGPIPE stopped. Never 0, so a gate cannot pass this way.
pub const CLOSED_PIPE_EXIT: i32 = 141;

/// Ends the process without a message when its reader is gone. SIGPIPE stays
/// ignored: its default would also kill us when a child closes its stdin.
pub fn exit_quietly_when_closed() {
    let report = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if info.payload_as_str().is_some_and(is_closed_pipe) {
            std::process::exit(CLOSED_PIPE_EXIT);
        }
        report(info);
    }));
}

/// The text of the panic in std's `print!` and `eprint!`, with the OS error of a closed pipe.
fn is_closed_pipe(message: &str) -> bool {
    let codes: &[&str] = if cfg!(windows) {
        &["(os error 109)", "(os error 232)"]
    } else {
        &["(os error 32)"]
    };
    message.starts_with("failed printing to std")
        && codes.iter().any(|code| message.ends_with(code))
}
