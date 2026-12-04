//! The structural digest `suggest` hands the agent: what a read-only agent
//! cannot cheaply gather with Read, Grep and Glob. Directory sizes, the largest
//! files, imports between top-level directories, config reads, module-level
//! instances and lint configs, all from the files tracked at HEAD.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::LazyLock;

use globset::{Glob, GlobSet, GlobSetBuilder};
use regex::Regex;

use super::section;

pub const MAX_TREE: usize = 40;
pub const MAX_TREE_BYTES: usize = 3072;
pub const MAX_LARGEST: usize = 15;
pub const MAX_EDGES: usize = 40;
pub const MAX_EDGE_BYTES: usize = 4096;
pub const MAX_SITES: usize = 25;
pub const MAX_SITE_BYTES: usize = 3072;
pub const MAX_LINT: usize = 30;
/// Files larger than this are counted by name only.
const MAX_READ_BYTES: u64 = 1024 * 1024;
/// Sample locations kept per import edge.
const EDGE_SAMPLES: usize = 2;
const SOURCE_EXTENSIONS: &[&str] = &[
    "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "rs", "py", "go", "java", "kt", "rb",
    "php", "cs", "swift", "dart", "vue", "svelte", "scala",
];
const VENDORED_DIRS: &[&str] = &[
    "vendor",
    "node_modules",
    "dist",
    "build",
    "generated",
    "third_party",
];
/// Top-level directories that hold one unit per child, as `src/<module>`.
const GROUPING_DIRS: &[&str] = &[
    "src", "packages", "apps", "crates", "libs", "services", "modules",
];
const LINT_CONFIGS: &[&str] = &[
    "eslint.config.*",
    ".eslintrc*",
    "biome.json",
    "biome.jsonc",
    ".oxlintrc.json",
    "tsconfig*.json",
    ".dependency-cruiser.*",
    "sgconfig.yml",
    "clippy.toml",
    ".clippy.toml",
    "rustfmt.toml",
    ".rustfmt.toml",
    "deny.toml",
    "ruff.toml",
    ".ruff.toml",
    "pyproject.toml",
    ".golangci.*",
    "knip.*",
    "dangerfile.*",
    ".semgrep*",
    ".editorconfig",
    "lefthook.yml",
    ".pre-commit-config.yaml",
];

static JS_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:\bfrom\s*|\bimport\s*\(?\s*|\brequire\s*\(\s*)['"]([^'"]+)['"]"#)
        .expect("a static regex compiles")
});
static RUST_USE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bcrate::([A-Za-z_][A-Za-z0-9_]*)").expect("a static regex compiles")
});
static PY_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:from\s+([A-Za-z_][\w.]*)\s+import|import\s+([A-Za-z_][\w.]*))")
        .expect("a static regex compiles")
});
static CONFIG_READ: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"process\.env\b|import\.meta\.env\b|Deno\.env\b|\benv::var(?:_os)?\s*\(|",
        r"\bos\.environ\b|\bos\.getenv\s*\(|System\.getenv\s*\(|\bos\.Getenv\s*\(|\bENV\[|",
        r#"(?:readFileSync|readFile|read_to_string|open)\s*\([^)]*\.(?:json|toml|ya?ml|ini|env)\b"#,
    ))
    .expect("a static regex compiles")
});
static INSTANCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:export\s+)?(?:const|let|var)\s+\w+(?:\s*:\s*[^=]+)?\s*=\s*(?:new\s+[A-Z]\w*|create[A-Z]\w*\s*\()|",
        r"^\s*(?:pub(?:\([\w:]+\))?\s+)?static\s+\w+\s*:\s*(?:Lazy|LazyLock|OnceLock|OnceCell|Mutex|RwLock)\b|",
        r"\blazy_static!|\bthread_local!|",
        r"^[A-Za-z_]\w*\s*=\s*[A-Z]\w*\(",
    ))
    .expect("a static regex compiles")
});

/// A module-level constant table or value, not a collaborator: `new Set([...])`, `new RegExp(...)`.
static CONSTANT_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"=\s*new\s+(?:Set|Map|WeakSet|WeakMap)\s*(?:<[^(]*>)?\s*\(\s*\[|",
        r"=\s*new\s+(?:RegExp|Date|URL|Error|TextEncoder|TextDecoder|Intl\.\w+)\b",
    ))
    .expect("a static regex compiles")
});
/// The environment as a parameter's default value: injectable, read only when the caller passes nothing.
static ENV_DEFAULT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\w+\s*(?::\s*[\w.<>\[\]]+)?\s*=\s*process\.env\b\s*[,)]")
        .expect("a static regex compiles")
});

/// One tracked source file with its text.
#[derive(Debug, Clone)]
pub struct Source {
    pub path: String,
    pub lines: usize,
    pub vendored: bool,
    pub text: String,
}

/// The tracked files of a repository, with source files read.
#[derive(Debug, Clone, Default)]
pub struct Digest {
    pub tracked: Vec<String>,
    pub sources: Vec<Source>,
}

impl Digest {
    /// Reads every tracked file at HEAD; empty when git fails.
    pub fn load(repo: &Path) -> Self {
        let tracked = tracked(repo);
        let sources = tracked
            .iter()
            .filter(|path| is_source(path))
            .filter_map(|path| read_source(repo, path))
            .collect();
        Digest { tracked, sources }
    }

    /// Source files outside vendored and generated directories.
    pub fn own_sources(&self) -> impl Iterator<Item = &Source> {
        self.sources.iter().filter(|source| !source.vendored)
    }

    /// The digest as prompt text, each part within its caps.
    pub fn render(&self) -> String {
        let mut out = String::from(
            "structural digest (computed by oncebitten from the files tracked at HEAD; read the files to confirm):\n\n",
        );
        out.push_str(&section(
            "directories: files, source files (tests), source lines",
            &self.tree(),
            MAX_TREE,
            MAX_TREE_BYTES,
        ));
        out.push_str(&section(
            "largest files",
            &self.largest(),
            MAX_LARGEST + 1,
            MAX_TREE_BYTES,
        ));
        out.push_str(&section(
            "imports between top-level directories: count (sample locations)",
            &self.edges(),
            MAX_EDGES,
            MAX_EDGE_BYTES,
        ));
        out.push_str(&section(
            "config reads (environment and config files): count per file, first site",
            &self.config_reads(),
            MAX_SITES,
            MAX_SITE_BYTES,
        ));
        out.push_str(&section(
            "module-level instances (singletons a caller cannot inject)",
            &self.instances(),
            MAX_SITES,
            MAX_SITE_BYTES,
        ));
        out.push_str(&section(
            "lint configs",
            &self.lint_configs(),
            MAX_LINT,
            MAX_SITE_BYTES,
        ));
        out
    }

    fn tree(&self) -> Vec<String> {
        #[derive(Default)]
        struct Dir {
            files: usize,
            sources: usize,
            tests: usize,
            lines: usize,
        }
        let mut dirs: BTreeMap<String, Dir> = BTreeMap::new();
        let by_path: BTreeMap<&str, &Source> =
            self.sources.iter().map(|s| (s.path.as_str(), s)).collect();
        for path in &self.tracked {
            for dir in ancestors(path) {
                let entry = dirs.entry(dir).or_default();
                entry.files += 1;
                if let Some(source) = by_path.get(path.as_str()) {
                    entry.sources += 1;
                    entry.lines += source.lines;
                    entry.tests += usize::from(is_test(path));
                }
            }
        }
        let (mut with_source, without): (Vec<_>, Vec<_>) =
            dirs.into_iter().partition(|(_, d)| d.sources > 0);
        with_source.sort_by(|a, b| b.1.lines.cmp(&a.1.lines).then(a.0.cmp(&b.0)));
        let mut lines: Vec<String> = with_source
            .into_iter()
            .map(|(dir, d)| {
                format!(
                    "{dir} {} files, {} source ({} tests), {} lines",
                    d.files, d.sources, d.tests, d.lines
                )
            })
            .collect();
        let rest: Vec<String> = without
            .into_iter()
            .filter(|(dir, _)| dir.matches('/').count() == 1)
            .map(|(dir, d)| format!("{dir} ({})", d.files))
            .collect();
        if !rest.is_empty() {
            lines.push(format!("no source: {}", rest.join(", ")));
        }
        lines
    }

    fn largest(&self) -> Vec<String> {
        let mut own: Vec<&Source> = self.own_sources().collect();
        let mut lines = Vec::new();
        if let Some(stats) = percentiles(&own) {
            lines.push(stats);
        }
        own.sort_by_key(|source| std::cmp::Reverse(source.lines));
        lines.extend(
            own.iter()
                .take(MAX_LARGEST)
                .map(|source| format!("{}: {} lines", source.path, source.lines)),
        );
        lines
    }

    fn edges(&self) -> Vec<String> {
        let tops: BTreeSet<String> = self.tracked.iter().map(|path| unit(path)).collect();
        let mut edges: BTreeMap<(String, String), (usize, Vec<String>)> = BTreeMap::new();
        for source in self.own_sources() {
            let from = unit(&source.path);
            for (line, target) in imports(source) {
                let Some(to) = resolve(&source.path, &target, &tops) else {
                    continue;
                };
                if to == from {
                    continue;
                }
                let entry = edges.entry((from.clone(), to)).or_default();
                entry.0 += 1;
                if entry.1.len() < EDGE_SAMPLES {
                    entry.1.push(format!("{}:{line}", source.path));
                }
            }
        }
        let mut sorted: Vec<_> = edges.iter().collect();
        sorted.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
        sorted
            .into_iter()
            .map(|((from, to), (count, samples))| {
                let both = if edges.contains_key(&(to.clone(), from.clone())) {
                    ", both ways"
                } else {
                    ""
                };
                format!("{from} -> {to}: {count} ({}{both})", samples.join(", "))
            })
            .collect()
    }

    fn config_reads(&self) -> Vec<String> {
        let mut sites: Vec<(bool, usize, String)> = self
            .own_sources()
            .filter_map(|source| {
                let hits: Vec<(usize, &str)> = numbered(&source.text)
                    .filter(|(_, line)| CONFIG_READ.is_match(line))
                    .collect();
                let (first, text) = hits.first()?;
                let defaults = hits
                    .iter()
                    .filter(|(_, line)| ENV_DEFAULT.is_match(line))
                    .count();
                let injected = if defaults > 0 {
                    format!(" ({defaults} as a parameter default)")
                } else {
                    String::new()
                };
                Some((
                    is_test(&source.path),
                    hits.len(),
                    format!(
                        "{}: {}{injected} at line {first}: {}",
                        source.path,
                        hits.len(),
                        text.trim()
                    ),
                ))
            })
            .collect();
        sites.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        let tests = sites.iter().filter(|site| site.0).count();
        let mut lines = vec![format!(
            "{} source files and {tests} test files read configuration directly; source files first",
            sites.len() - tests
        )];
        lines.extend(sites.into_iter().map(|(_, _, line)| line));
        lines
    }

    fn instances(&self) -> Vec<String> {
        self.own_sources()
            .filter(|source| !is_test(&source.path))
            .flat_map(|source| {
                numbered(&source.text)
                    .filter(|(_, line)| INSTANCE.is_match(line) && !CONSTANT_VALUE.is_match(line))
                    .map(|(number, line)| format!("{}:{number}: {}", source.path, line.trim()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn lint_configs(&self) -> Vec<String> {
        let set = glob_set(LINT_CONFIGS);
        self.tracked
            .iter()
            .filter(|path| path.matches('/').count() <= 2)
            .filter(|path| set.is_match(file_name(path)))
            .cloned()
            .collect()
    }
}

/// `p50`, `p90`, `p95` and `max` line counts of `sources`.
fn percentiles(sources: &[&Source]) -> Option<String> {
    let mut lines: Vec<usize> = sources.iter().map(|source| source.lines).collect();
    lines.sort_unstable();
    let at = |p: usize| lines[(lines.len() * p / 100).min(lines.len() - 1)];
    let max = *lines.last()?;
    Some(format!(
        "{} source files (vendored left out): lines p50 {}, p90 {}, p95 {}, max {max}",
        lines.len(),
        at(50),
        at(90),
        at(95)
    ))
}

/// Paths tracked at HEAD; empty when git fails.
pub fn tracked(repo: &Path) -> Vec<String> {
    Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(repo)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .split('\0')
                .filter(|path| !path.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn read_source(repo: &Path, path: &str) -> Option<Source> {
    let full = repo.join(path);
    if fs::metadata(&full).ok()?.len() > MAX_READ_BYTES {
        return None;
    }
    let text = fs::read_to_string(&full).ok()?;
    Some(Source {
        path: path.to_owned(),
        lines: text.lines().count(),
        vendored: is_vendored(path),
        text,
    })
}

pub fn extension(path: &str) -> Option<&str> {
    let name = file_name(path);
    name.rsplit_once('.').map(|(_, ext)| ext)
}

pub fn is_source(path: &str) -> bool {
    extension(path).is_some_and(|ext| SOURCE_EXTENSIONS.contains(&ext))
}

fn is_vendored(path: &str) -> bool {
    let name = file_name(path);
    path.split('/').any(|part| VENDORED_DIRS.contains(&part))
        || name.contains(".min.")
        || name.contains(".generated.")
}

pub fn is_test(path: &str) -> bool {
    let name = file_name(path);
    path.split('/')
        .any(|part| matches!(part, "test" | "tests" | "__tests__" | "spec"))
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.contains("_test.")
        || name.starts_with("test_")
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `dir/` and, under a top-level directory with subdirectories, `dir/sub/`.
fn ancestors(path: &str) -> Vec<String> {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.len() {
        1 => vec!["./".to_owned()],
        2 => vec![format!("{}/", parts[0])],
        _ => vec![
            format!("{}/", parts[0]),
            format!("{}/{}/", parts[0], parts[1]),
        ],
    }
}

/// The unit an import edge joins: the top-level directory, or `src/<module>`
/// under a grouping directory such as `src` or `packages`.
pub fn unit(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.as_slice() {
        [_] => ".".to_owned(),
        [top, rest @ ..] if GROUPING_DIRS.contains(top) => {
            let child = rest[0];
            let child = if rest.len() == 1 {
                child.rsplit_once('.').map_or(child, |(stem, _)| stem)
            } else {
                child
            };
            format!("{top}/{child}")
        }
        [top, ..] => (*top).to_owned(),
        [] => ".".to_owned(),
    }
}

/// Import targets in `source` with their line numbers.
fn imports(source: &Source) -> Vec<(usize, String)> {
    let ext = extension(&source.path).unwrap_or("");
    let mut out = Vec::new();
    for (number, line) in numbered(&source.text) {
        match ext {
            "rs" => out.extend(
                RUST_USE
                    .captures_iter(line)
                    .map(|c| (number, format!("crate::{}", &c[1]))),
            ),
            "py" => out.extend(PY_IMPORT.captures(line).and_then(|c| {
                c.get(1)
                    .or(c.get(2))
                    .map(|m| (number, format!("py:{}", m.as_str())))
            })),
            _ => out.extend(
                JS_IMPORT
                    .captures_iter(line)
                    .map(|c| (number, c[1].to_owned())),
            ),
        }
    }
    out
}

/// The unit an import names, when it is a file in this repository.
fn resolve(from: &str, target: &str, units: &BTreeSet<String>) -> Option<String> {
    let path = if let Some(module) = target.strip_prefix("crate::") {
        let root = from.find("src/").map(|at| &from[..at + 4])?;
        format!("{root}{module}.rs")
    } else if let Some(module) = target.strip_prefix("py:") {
        let first = module.split('.').next()?;
        let path = format!("{first}/__init__.py");
        if units.contains(first) {
            path
        } else {
            format!("src/{path}")
        }
    } else if target.starts_with('.') {
        normalize(&format!("{}/{target}", parent(from)))?
    } else {
        return None;
    };
    let to = unit(&path);
    units.contains(&to).then_some(to)
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// `a/b/../c` as `a/c`; `None` when it climbs out of the repository.
fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn numbered(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines()
        .enumerate()
        .map(|(index, line)| (index + 1, line))
}

fn glob_set(patterns: &[&str]) -> GlobSet {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        if let Ok(glob) = Glob::new(pattern) {
            builder.add(glob);
        }
    }
    builder.build().unwrap_or_else(|_| GlobSet::empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_group_src_children_and_strip_extensions() {
        assert_eq!(unit("lib/a.ts"), "lib");
        assert_eq!(unit("src/suggest/mod.rs"), "src/suggest");
        assert_eq!(unit("src/main.rs"), "src/main");
        assert_eq!(unit("README.md"), ".");
    }

    #[test]
    fn relative_imports_resolve_to_their_unit() {
        let units: BTreeSet<String> = ["web", "lib"].map(str::to_owned).into();
        assert_eq!(
            resolve("web/a.ts", "../lib/b", &units),
            Some("lib".to_owned())
        );
        assert_eq!(resolve("web/a.ts", "react", &units), None);
        assert_eq!(resolve("web/a.ts", "../../x", &units), None);
    }
}
