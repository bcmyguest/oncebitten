//! What `oncebitten draft code` says about a pattern: a whole one in place of
//! a fragment, the imports it misses, and the linter setting that covers it.

use regex::Regex;
use serde_json::{json, Value};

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

/// `pattern` with its name written from the module down, once per module it can
/// come from: `datetime.datetime.utcnow()` for `datetime.utcnow()`. Empty when
/// nothing says which module that is.
pub fn from_module(language: &str, pattern: &str, import: Option<&Import>) -> Vec<String> {
    let (Some(root), Some(dotted)) = (imported_name(language, pattern), name(pattern)) else {
        return Vec::new();
    };
    let within = |module: &str| in_other_form(pattern, dotted, &format!("{module}.{dotted}"));
    if without_module(dotted).is_some() {
        return vec![pattern.to_owned()];
    }
    if let Some(Import::From(module)) = import {
        return match module.starts_with('.') {
            true => Vec::new(),
            false => vec![within(module)],
        };
    }
    let class = CLASSES.iter().find(|(class, _)| *class == root);
    let module = (import == Some(&Import::Module)).then(|| pattern.to_owned());
    let class = class.map(|(_, module)| within(module));
    class.into_iter().chain(module).collect()
}

/// The entries of an ast-grep `any:` that find `full`, a pattern named from its
/// module down, under every name an import gives it. Each ties the call to its
/// import through the metavariable `$IMPORTED`. A call that `patterns` finds
/// anyway gets no entry.
pub fn renamed_imports(full: &str, patterns: &[String]) -> Vec<String> {
    let Some(dotted) = name(full) else {
        return Vec::new();
    };
    let call = &full[dotted.len()..];
    let parts: Vec<&str> = dotted.split('.').collect();
    let mut entries = Vec::new();
    for at in 0..parts.len() {
        let (module, rest) = (parts[..at].join("."), &parts[at + 1..]);
        let used = |first: &str| [&[first], rest].concat().join(".") + call;
        // A bare name without a call would match every mention of it.
        if rest.is_empty() && call.is_empty() {
            continue;
        }
        let renamed = |name: &str| {
            format!(
                "kind: aliased_import, all: [{{ has: {{ field: name, regex: '^{}$' }} }}, \
                 {{ has: {{ field: alias, pattern: $IMPORTED }} }}]",
                regex::escape(name)
            )
        };
        if !rest.is_empty() {
            let name = parts[..=at].join(".");
            entries.push(tied(
                &used("$IMPORTED"),
                "import_statement",
                &[renamed(&name)],
            ));
        }
        if at > 0 {
            let from = format!("field: module_name, regex: '^{}$'", regex::escape(&module));
            let plain = format!(
                "kind: dotted_name, regex: '^{}$', follows: {{ regex: '^import$', stopBy: end }}",
                regex::escape(parts[at])
            );
            for (first, import) in [("$IMPORTED", renamed(parts[at])), (parts[at], plain)] {
                let import = [from.clone(), import];
                let used = used(first);
                if !patterns.contains(&used) {
                    entries.push(tied(&used, "import_from_statement", &import));
                }
            }
        }
    }
    entries
}

/// One entry of an `any:`: `pattern` in a file that has an import of `kind` with all of `parts`.
fn tied(pattern: &str, kind: &str, parts: &[String]) -> String {
    let parts: String = parts
        .iter()
        .map(|part| format!("                - has: {{ {part} }}\n"))
        .collect();
    format!(
        "    - all:
        - pattern: {pattern}
        - inside:
            kind: module
            stopBy: end
            has:
              kind: {kind}
              stopBy: end
              all:
{parts}"
    )
}

/// The import line that a snippet with the name of `pattern` needs.
pub fn import_line(pattern: &str, import: Option<&Import>) -> Option<String> {
    let dotted = name(pattern)?;
    let (root, _) = dotted.split_once('.')?;
    Some(match import? {
        Import::From(module) if without_module(dotted).is_none() => {
            format!("from {module} import {root}")
        }
        _ => format!("import {root}"),
    })
}

/// The dotted name of `pattern`, when `code` holds it whole.
pub fn named_in<'a>(pattern: &'a str, code: &str) -> Option<&'a str> {
    let dotted = name(pattern)?;
    let whole = Regex::new(&format!(r"(?:^|[^\w.]){}\b", regex::escape(dotted))).ok()?;
    whole.is_match(code).then_some(dotted)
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

/// One setting of a linter that covers a pattern.
#[derive(Debug, Clone, PartialEq)]
pub enum Setting {
    /// A ruff rule to select.
    RuffRule(&'static str),
    /// A full Python name for ruff's list of banned ones.
    RuffBanned(String),
    /// An ESLint rule without options.
    EslintRule(&'static str),
    /// An entry in the options of one of ESLint's `no-restricted-…` rules.
    EslintRestricted {
        rule: &'static str,
        option: Vec<(&'static str, Value)>,
    },
}

impl Setting {
    pub fn tool(&self) -> &'static str {
        match self {
            Setting::RuffRule(_) | Setting::RuffBanned(_) => "ruff",
            Setting::EslintRule(_) | Setting::EslintRestricted { .. } => "eslint",
        }
    }

    pub fn rule(&self) -> &'static str {
        match self {
            Setting::RuffBanned(_) => "TID251",
            Setting::RuffRule(rule)
            | Setting::EslintRule(rule)
            | Setting::EslintRestricted { rule, .. } => rule,
        }
    }

    /// What the setting flags, where that can be more than the pattern matches.
    pub fn reach(&self) -> Option<String> {
        match self {
            Setting::RuffBanned(name) => {
                Some(format!("it flags every use of {name}, its import too"))
            }
            Setting::RuffRule(rule) | Setting::EslintRule(rule) => Some(format!(
                "it flags everything that the linter's rule {rule} covers"
            )),
            Setting::EslintRestricted { option, .. } => match &option[..] {
                [("object", object), ("property", property)] => Some(format!(
                    "it flags every use of {}.{}, with any arguments or without a call",
                    object.as_str()?,
                    property.as_str()?
                )),
                [("name", module)] => Some(format!(
                    "it flags every import and re-export from {}, whatever it takes",
                    module.as_str()?
                )),
                [("name", module), ("importNames", names)] => Some(format!(
                    "it flags every import and re-export of {} from {}, `import *` and lines that \
                     take more names too",
                    names.get(0)?.as_str()?,
                    module.as_str()?
                )),
                _ => None,
            },
        }
    }
}

impl std::fmt::Display for Setting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Setting::RuffRule(rule) => write!(f, "ruff covers this too: select {rule}"),
            Setting::RuffBanned(name) => write!(
                f,
                "ruff covers this too, under any imported name: select TID251 and set \
                 lint.flake8-tidy-imports.banned-api.\"{name}\".msg"
            ),
            Setting::EslintRule(rule) => {
                write!(f, "ESLint covers this too: \"{rule}\": \"error\"")
            }
            Setting::EslintRestricted { rule, option } => {
                let pairs = option
                    .iter()
                    .map(|(key, value)| format!("\"{key}\": {value}"));
                let pairs: Vec<String> = pairs.collect();
                write!(
                    f,
                    "ESLint covers this too: \"{rule}\": [\"error\", {{{}}}]",
                    pairs.join(", ")
                )
            }
        }
    }
}

/// What to tell a person about [`setting`].
pub fn linter(language: &str, pattern: &str, import: Option<&Import>) -> Option<String> {
    setting(language, pattern, import).map(|setting| setting.to_string())
}

/// The ruff or ESLint setting that covers the pattern.
pub fn setting(language: &str, pattern: &str, import: Option<&Import>) -> Option<Setting> {
    let known = |rules: &[(&str, &'static str)], name: &str| {
        let found = rules.iter().find(|(known, _)| *known == name);
        found.map(|(_, rule)| *rule)
    };
    if is_python(language) {
        if Regex::new(r"^try:\s[\s\S]*\nexcept:\s")
            .ok()?
            .is_match(pattern)
        {
            return Some(Setting::RuffRule("E722"));
        }
        let dotted = name(pattern)?;
        if let Some(rule) = known(RUFF, dotted) {
            return Some(Setting::RuffRule(rule));
        }
        let full = match import? {
            Import::Module => dotted.to_owned(),
            _ if without_module(dotted).is_some() => dotted.to_owned(),
            Import::From(module) if module.starts_with('.') => return None,
            Import::From(module) => format!("{module}.{dotted}"),
        };
        return dotted.contains('.').then_some(Setting::RuffBanned(full));
    }
    if !["javascript", "js", "jsx", "typescript", "ts", "tsx"].contains(&&*language.to_lowercase())
    {
        return None;
    }
    let pattern = pattern.trim().trim_end_matches(';');
    if let Some(option) = restricted_import(pattern) {
        return Some(Setting::EslintRestricted {
            rule: "no-restricted-imports",
            option,
        });
    }
    let syntax = |selector: String| Setting::EslintRestricted {
        rule: "no-restricted-syntax",
        option: vec![("selector", selector.into())],
    };
    if Regex::new(r"^\$\w+\s+as\s+any$").ok()?.is_match(pattern) {
        return Some(syntax("TSAsExpression > TSAnyKeyword".to_owned()));
    }
    let (pattern, node) = match pattern.strip_prefix("new ") {
        Some(made) => (made, "NewExpression"),
        None => (pattern, "CallExpression"),
    };
    let dotted = name(pattern)?;
    if let (Some(rule), "CallExpression") = (known(ESLINT, dotted), node) {
        return Some(Setting::EslintRule(rule));
    }
    let Some((object, property)) = dotted.split_once('.') else {
        // Any arguments, or the setting would flag calls that the pattern leaves alone.
        return pattern
            .contains("$$$")
            .then(|| syntax(format!("{node}[callee.name='{dotted}']")));
    };
    let plain = node == "CallExpression" && object != "this" && !property.contains('.');
    plain.then(|| Setting::EslintRestricted {
        rule: "no-restricted-properties",
        option: vec![("object", object.into()), ("property", property.into())],
    })
}

/// The `no-restricted-imports` entry for an import pattern: the whole module, or
/// the one name that the pattern takes from it.
fn restricted_import(pattern: &str) -> Option<Vec<(&'static str, Value)>> {
    let import =
        Regex::new(r#"^import\s+(?:(?P<what>.+?)\s+from\s+)?["'](?P<module>[^"'$]+)["']$"#).ok()?;
    let found = import.captures(pattern)?;
    let mut option = vec![("name", Value::from(&found["module"]))];
    let Some(what) = found.name("what") else {
        return Some(option);
    };
    let what = what.as_str();
    let braced = what
        .strip_prefix('{')
        .and_then(|what| what.strip_suffix('}'));
    let taken = braced.unwrap_or(what).trim();
    if !Regex::new(r"^\$*\w+$").ok()?.is_match(taken) {
        return None;
    }
    match braced {
        Some(_) if taken.starts_with('$') => {}
        Some(_) => option.push(("importNames", json!([taken]))),
        None => option.push(("importNames", json!(["default"]))),
    }
    Some(option)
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
