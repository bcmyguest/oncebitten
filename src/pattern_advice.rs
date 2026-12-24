//! What `oncebitten draft code` says about a pattern: a whole one in place of
//! a fragment, the imports it misses, and the linter setting that covers it.

use regex::Regex;

/// A name, called or not, with arguments that match any call.
const NAME: &str = r"^([A-Za-z_][\w.]*)(?:\(\s*(?:\$\$\$\w*)?\s*\))?$";
/// Python names and ruff's own rule for each.
const RUFF: &[(&str, &str)] = &[("print", "T201"), ("eval", "S307"), ("exec", "S102")];
/// JavaScript names and ESLint's own rule for each.
const ESLINT: &[(&str, &str)] = &[
    ("eval", "no-eval"),
    ("alert", "no-alert"),
    ("debugger", "no-debugger"),
];
/// Python classes used both as `Class.method()` and as `module.Class.method()`,
/// each with its module.
const CLASSES: &[(&str, &str)] = &[
    ("datetime", "datetime"),
    ("date", "datetime"),
    ("Path", "pathlib"),
    ("Decimal", "decimal"),
];
const OPENERS: [&str; 5] = ["if ", "for ", "while ", "with ", "def "];

/// How a Python file gets the first name of a dotted one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Import {
    /// `import time`
    Module,
    /// `from datetime import datetime`, with the module.
    From(String),
}

/// `time` for the pattern `time.time()`; `None` when the pattern is no dotted
/// Python name that an import could rename.
pub fn imported_name<'a>(language: &str, pattern: &'a str) -> Option<&'a str> {
    let (root, _) = name(pattern)?.split_once('.')?;
    (is_python(language) && !["self", "cls"].contains(&root)).then_some(root)
}

/// How `source` imports `root`, from its first import of that name.
pub fn import_of(root: &str, source: &str) -> Option<Import> {
    let root = regex::escape(root);
    let import = Regex::new(&format!(
        r"(?m)^\s*(?:from\s+(\S+)\s+import\s+(?:[^#\n]*,\s*)?\(?\s*{root}\s*(?:[,)#]|$)|import\s+(?:[^#\n]*,\s*)?{root}\s*(?:[,#]|$))"
    ))
    .ok()?;
    import.captures(source).map(|found| match found.get(1) {
        Some(module) => Import::From(module.as_str().to_owned()),
        None => Import::Module,
    })
}

/// The same call under the other import: `datetime.datetime.utcnow()` for
/// `datetime.utcnow()` and the reverse, with the import that leads to it.
/// `None` when the name alone does not say which module it comes from.
pub fn other_form(
    language: &str,
    pattern: &str,
    import: Option<&Import>,
) -> Option<(String, String)> {
    let root = imported_name(language, pattern)?;
    let dotted = name(pattern)?;
    if let Some(short) = without_module(dotted) {
        let class = short.split('.').next()?;
        return Some((
            in_other_form(pattern, dotted, short),
            format!("from {root} import {class}"),
        ));
    }
    let module = match import {
        Some(Import::From(module)) => module.as_str(),
        _ => CLASSES.iter().find(|(class, _)| *class == root)?.1,
    };
    if module.starts_with('.') {
        return None;
    }
    let full = format!("{module}.{dotted}");
    Some((
        in_other_form(pattern, dotted, &full),
        format!("import {module}"),
    ))
}

/// `code` with the name of the pattern `from` replaced by that of `to`.
pub fn in_other_form(code: &str, from: &str, to: &str) -> String {
    let (Some(from), Some(to)) = (name(from), name(to)) else {
        return code.to_owned();
    };
    code.replacen(from, to, 1)
}

/// `date.today` for `datetime.date.today`, a class called through its module.
fn without_module(dotted: &str) -> Option<&str> {
    let (module, rest) = dotted.split_once('.')?;
    let (class, _) = rest.split_once('.')?;
    CLASSES.contains(&(class, module)).then_some(rest)
}

/// Which spellings the pattern misses. A pattern matches the text of a call and
/// knows nothing of imports.
pub fn misses(pattern: &str, import: Option<&Import>) -> Option<String> {
    let dotted = name(pattern)?;
    let (root, member) = dotted.split_once('.')?;
    let examples = match import {
        Some(Import::Module) if !member.contains('.') => {
            let short = &root[..1];
            format!("`import {root} as {short}` or `from {root} import {member}`")
        }
        Some(Import::Module) => format!("`import {root} as {}`", &root[..1]),
        Some(Import::From(module)) => format!("`from {module} import {root} as {}`", &root[..1]),
        None => {
            return Some(format!(
                "not caught: `{dotted}` imported under another name"
            ))
        }
    };
    Some(format!(
        "not caught: `{dotted}` imported under another name, as after {examples}"
    ))
}

/// The ruff or ESLint setting that covers the pattern.
pub fn linter(language: &str, pattern: &str, import: Option<&Import>) -> Option<String> {
    let known = |rules: &[(&str, &'static str)], name: &str| {
        let found = rules.iter().find(|(known, _)| *known == name);
        found.map(|(_, rule)| *rule)
    };
    if is_python(language) {
        if Regex::new(r"^try:\s[\s\S]*\nexcept:\s")
            .ok()?
            .is_match(pattern)
        {
            return Some("ruff covers this too: select E722".to_owned());
        }
        let dotted = name(pattern)?;
        if let Some(rule) = known(RUFF, dotted) {
            return Some(format!("ruff covers this too: select {rule}"));
        }
        let full = match import? {
            Import::Module => dotted.to_owned(),
            _ if without_module(dotted).is_some() => dotted.to_owned(),
            Import::From(module) if module.starts_with('.') => return None,
            Import::From(module) => format!("{module}.{dotted}"),
        };
        return dotted.contains('.').then(|| {
            format!(
                "ruff covers this too, under any imported name: select TID251 and set \
                 lint.flake8-tidy-imports.banned-api.\"{full}\".msg"
            )
        });
    }
    if !["javascript", "js", "jsx", "typescript", "ts", "tsx"].contains(&&*language.to_lowercase())
    {
        return None;
    }
    let dotted = name(pattern.trim_end_matches(';'))?;
    if let Some(rule) = known(ESLINT, dotted) {
        return Some(format!("ESLint covers this too: \"{rule}\": \"error\""));
    }
    let (object, property) = dotted.split_once('.')?;
    (object != "this" && !property.contains('.')).then(|| {
        format!(
            "ESLint covers this too: \"no-restricted-properties\": [\"error\", \
             {{\"object\": \"{object}\", \"property\": \"{property}\"}}]"
        )
    })
}

/// Whole statements that the fragment `pattern` may stand for, most likely first.
pub fn completed(language: &str, pattern: &str) -> Vec<String> {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return Vec::new();
    }
    let mut whole = Vec::new();
    let value = if pattern.starts_with('.') {
        "$VALUE"
    } else {
        ""
    };
    let arguments = if pattern.ends_with('(') {
        "$$$ARGS)"
    } else {
        ""
    };
    if !value.is_empty() || !arguments.is_empty() {
        whole.push(format!("{value}{pattern}{arguments}"));
    }
    if is_python(language) && pattern.ends_with(':') {
        if pattern.starts_with("except") {
            whole.push(format!("try:\n    $$$BODY\n{pattern}\n    $$$HANDLER"));
        } else if pattern == "finally:" {
            whole.push("try:\n    $$$BODY\nfinally:\n    $$$LAST".to_owned());
        } else if OPENERS.iter().any(|word| pattern.starts_with(word)) {
            whole.push(format!("{pattern}\n    $$$BODY"));
        }
    }
    if !is_python(language) && pattern.starts_with("catch") {
        whole.push(format!("try {{ $$$BODY }} {pattern}"));
    }
    whole
}

fn is_python(language: &str) -> bool {
    ["python", "py"].contains(&&*language.to_lowercase())
}

fn name(pattern: &str) -> Option<&str> {
    let regex = Regex::new(NAME).expect("the pattern is a constant");
    let found = regex.captures(pattern.trim())?.get(1)?.as_str();
    (!found.ends_with('.') && !found.contains("..")).then_some(found)
}
