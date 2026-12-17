use oncebitten::engine::judge::{
    ground, new_side_lines, NewLine, Reported, Source, MIN_QUOTE_CHARS,
};

const DIFF: &str = concat!(
    "diff --git a/src/app.py b/src/app.py\n",
    "index 1111111..2222222 100644\n",
    "--- a/src/app.py\n",
    "+++ b/src/app.py\n",
    "@@ -1,3 +1,4 @@ def run():\n",
    " import os\n",
    "-x = 1\n",
    "+x = 2\n",
    "+TIMEOUT = 30\n",
    " y = 3\n",
    "@@ -20,2 +21,2 @@\n",
    " a = 1\n",
    "-b = 2\n",
    "\\ No newline at end of file\n",
    "+b = 5\n",
);

fn line(number: usize, text: &str, added: bool) -> NewLine {
    NewLine {
        number,
        text: text.to_owned(),
        added,
    }
}

fn source() -> Vec<Source> {
    vec![Source {
        path: "src/app.py".to_owned(),
        lines: vec![
            line(1, "import os", false),
            line(2, "x = 2", true),
            line(3, "TIMEOUT = 30", true),
            line(4, "y = 3", false),
        ],
    }]
}

fn reported(path: &str, line: usize, quote: &str) -> Reported {
    Reported {
        path: path.to_owned(),
        line,
        quote: quote.to_owned(),
        why: "why".to_owned(),
    }
}

#[test]
fn new_side_lines_numbers_added_and_context_lines_and_skips_removed_ones() {
    let lines = new_side_lines(DIFF);

    assert_eq!(
        lines,
        vec![
            line(1, "import os", false),
            line(2, "x = 2", true),
            line(3, "TIMEOUT = 30", true),
            line(4, "y = 3", false),
            line(21, "a = 1", false),
            line(22, "b = 5", true),
        ]
    );
}

#[test]
fn ground_keeps_a_quote_found_on_the_cited_line() {
    let (findings, dropped) = ground(
        vec![reported("src/app.py", 3, "  TIMEOUT = 30 ")],
        &source(),
    );

    assert_eq!(dropped, 0);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].line, Some(3));
    assert_eq!(findings[0].text.as_deref(), Some("TIMEOUT = 30"));
    assert_eq!(findings[0].message, "why");
}

#[test]
fn ground_drops_a_quote_on_another_line_another_path_or_an_empty_quote() {
    let reports = vec![
        reported("src/app.py", 2, "TIMEOUT = 30"),
        reported("src/other.py", 3, "TIMEOUT = 30"),
        reported("src/app.py", 99, "TIMEOUT = 30"),
        reported("src/app.py", 3, "   "),
    ];

    let (findings, dropped) = ground(reports, &source());

    assert!(findings.is_empty());
    assert_eq!(dropped, 4);
}

#[test]
fn ground_drops_a_quote_on_an_unchanged_context_line() {
    let (findings, dropped) = ground(vec![reported("src/app.py", 1, "import os")], &source());

    assert!(findings.is_empty());
    assert_eq!(dropped, 1);
}

#[test]
fn new_side_lines_keeps_reading_a_hunk_past_an_empty_context_line() {
    let diff = "@@ -1,3 +1,3 @@\n a = 1\n\n-b = 2\n+b = 3\n";

    assert_eq!(
        new_side_lines(diff),
        vec![
            line(1, "a = 1", false),
            line(2, "", false),
            line(3, "b = 3", true)
        ]
    );
}

#[test]
fn ground_drops_a_quote_shorter_than_the_minimum() {
    let short = "TIMEOUT = 30"
        .chars()
        .take(MIN_QUOTE_CHARS - 1)
        .collect::<String>();
    let reports = vec![
        reported("src/app.py", 3, "="),
        reported("src/app.py", 3, &short),
    ];

    let (findings, dropped) = ground(reports, &source());

    assert!(findings.is_empty());
    assert_eq!(dropped, 2);
}
