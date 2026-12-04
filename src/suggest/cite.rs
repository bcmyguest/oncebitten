//! Checks the code locations a candidate cites, so a convention rests on
//! files that exist rather than on what the agent remembers.

use std::path::{Component, Path};

/// Whether `location` (`path`, `path:line` or `path:line-line`) names a file
/// in `repo` and, with a line, a line inside it. Returns why not.
pub fn check(repo: &Path, location: &str) -> Result<(), String> {
    let location = location.trim();
    let (path, lines) = split(location);
    let relative = Path::new(path);
    if path.is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(format!("{location}: not a path inside the repository"));
    }
    let text = std::fs::read_to_string(repo.join(relative))
        .map_err(|_| format!("{location}: no such file"))?;
    if let Some(last) = lines {
        let count = text.lines().count();
        if last == 0 || last > count {
            return Err(format!("{location}: the file has {count} lines"));
        }
    }
    Ok(())
}

/// The path of a location and its last cited line, if any.
pub fn split(location: &str) -> (&str, Option<usize>) {
    let Some((path, suffix)) = location.rsplit_once(':') else {
        return (location, None);
    };
    let last = suffix.rsplit('-').next().unwrap_or(suffix);
    match last.parse() {
        Ok(line) if suffix.split('-').all(|part| part.parse::<usize>().is_ok()) => {
            (path, Some(line))
        }
        _ => (location, None),
    }
}

/// The path of a location, for counting files: the text before `:` or ` `.
pub fn path_of(location: &str) -> &str {
    let end = location.find([':', ' ']).unwrap_or(location.len());
    &location[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_reads_lines_and_ranges() {
        assert_eq!(split("a/b.ts:3"), ("a/b.ts", Some(3)));
        assert_eq!(split("a/b.ts:3-9"), ("a/b.ts", Some(9)));
        assert_eq!(split("a/b.ts"), ("a/b.ts", None));
        assert_eq!(split("a/b.ts:x"), ("a/b.ts:x", None));
    }

    #[test]
    fn check_refuses_escapes_missing_files_and_lines_past_the_end() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("a.ts"), "one\ntwo\n").unwrap();
        assert!(check(dir.path(), "a.ts:2").is_ok());
        assert!(check(dir.path(), "a.ts:3").is_err());
        assert!(check(dir.path(), "b.ts").is_err());
        assert!(check(dir.path(), "../a.ts").is_err());
        assert!(check(dir.path(), "/etc/passwd").is_err());
    }
}
