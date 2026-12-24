use std::path::Path;

use oncebitten::checker;
use oncebitten::pipe;
use oncebitten::replay::CheckKind;

const USAGE: &str = "usage: oncebitten-checker [--as <path>] <rule.yml> <file> | [--as <path>] diff <rule.toml> <file>";

fn main() {
    pipe::exit_quietly_when_closed();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (shown, rest) = match args.as_slice() {
        [flag, shown, rest @ ..] if flag == "--as" => (Some(shown), rest),
        rest => (None, rest),
    };
    let report = match rest {
        [mode, rule, target] if mode == "diff" => {
            run(CheckKind::Diff, rule, target, shown.unwrap_or(target))
        }
        [rule, target] => run(CheckKind::AstGrep, rule, target, shown.unwrap_or(target)),
        _ => checker::error("", USAGE),
    };
    println!("{report}");
}

fn run(kind: CheckKind, rule: &str, target: &str, shown: &str) -> serde_json::Value {
    checker::report(kind, Path::new(rule), Path::new(target), shown)
}
