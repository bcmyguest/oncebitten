use oncebitten::pattern_advice::{completed, import_of, imported_name, linter, misses, Import};

fn from(module: &str) -> Option<Import> {
    Some(Import::From(module.to_owned()))
}

#[test]
fn an_import_is_read_as_python_writes_it() {
    for (source, expected) in [
        ("import time\n", Some(Import::Module)),
        (
            "def f():\n    import os, time  # late\n",
            Some(Import::Module),
        ),
        ("from datetime import date, time\n", from("datetime")),
        ("from datetime import (time)\n", from("datetime")),
        ("from . import time\n", from(".")),
        ("import time as t\n", None),
        ("from time import time as now\n", None),
        ("import timeit\n", None),
        ("time = 1\n", None),
    ] {
        assert_eq!(import_of("time", source), expected, "{source}");
    }
}

#[test]
fn only_a_dotted_python_name_can_be_imported_under_another() {
    for pattern in ["time.time()", "time.time", "time.time($$$ARGS)"] {
        assert_eq!(imported_name("python", pattern), Some("time"), "{pattern}");
    }
    for pattern in [
        "eval($$$)",
        "self.save()",
        "$X.unwrap()",
        "a.b(1)",
        "a.b + 1",
    ] {
        assert_eq!(imported_name("python", pattern), None, "{pattern}");
    }
    assert_eq!(imported_name("javascript", "process.exit()"), None);
}

#[test]
fn the_missed_imports_are_named_after_the_real_one() {
    let line = misses("time.time()", Some(&Import::Module)).unwrap();
    assert!(line.contains("`import time as t` or `from time import time`"));
    let line = misses("datetime.utcnow()", from("datetime").as_ref()).unwrap();
    assert!(
        line.contains("`from datetime import datetime as d`"),
        "{line}"
    );
    assert_eq!(
        misses("df.append()", None).unwrap(),
        "not caught: `df.append` imported under another name"
    );
}

#[test]
fn a_linter_setting_is_named_only_when_it_covers_the_pattern() {
    let module = Some(Import::Module);
    for (language, pattern, import, setting) in [
        (
            "python",
            "time.time()",
            &module,
            "banned-api.\"time.time\".msg",
        ),
        (
            "python",
            "datetime.utcnow()",
            &from("datetime"),
            "banned-api.\"datetime.datetime.utcnow\".msg",
        ),
        ("python", "eval($$$ARGS)", &None, "select S307"),
        (
            "python",
            "try:\n    $$$A\nexcept:\n    $$$B",
            &None,
            "select E722",
        ),
        (
            "typescript",
            "process.exit($$$)",
            &None,
            "{\"object\": \"process\", \"property\": \"exit\"}",
        ),
        ("javascript", "debugger;", &None, "\"no-debugger\""),
    ] {
        let line = linter(language, pattern, import.as_ref()).unwrap_or_default();
        assert!(line.contains(setting), "{pattern}: {line}");
    }
    for (language, pattern) in [
        ("python", "df.append($$$)"),
        ("python", "yaml.load($X)"),
        ("python", "foo($$$)"),
        ("python", "try:\n    $$$A\nexcept OSError:\n    $$$B"),
        ("javascript", "this.save()"),
        ("javascript", "a.b.c()"),
        ("rust", "std.exit()"),
    ] {
        assert_eq!(linter(language, pattern, None), None, "{pattern}");
    }
    assert_eq!(linter("python", "clock.now()", from(".").as_ref()), None);
}

#[test]
fn a_fragment_is_completed_and_whole_code_is_not() {
    assert_eq!(completed("rust", ".unwrap()"), ["$VALUE.unwrap()"]);
    assert_eq!(completed("python", "eval("), ["eval($$$ARGS)"]);
    assert_eq!(completed("rust", ".expect("), ["$VALUE.expect($$$ARGS)"]);
    assert_eq!(
        completed("python", "if $X:"),
        ["if $X:\n    $$$BODY".to_owned()]
    );
    assert_eq!(completed("python", "eval(x)"), Vec::<String>::new());
    assert_eq!(completed("python", " "), Vec::<String>::new());
}
