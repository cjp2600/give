use give::terminal::{Cell, CellFlags};
use regex::Regex;
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub path: PathBuf,
    pub line: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    File(Location),
    Url(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub cells: Range<usize>,
    pub target: Target,
}

fn location(root: &Path, remote_root: Option<&Path>, raw: &str) -> Option<Location> {
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?::([0-9]+)(?::[0-9]+|-[0-9]+)?|#L([0-9]+)(?:-L?[0-9]+)?)$").unwrap()
    });
    let suffix = SUFFIX.captures(raw);
    let (path, line) = match suffix {
        Some(c) => (
            &raw[..c.get(0)?.start()],
            Some(c.get(1).or_else(|| c.get(2))?.as_str().parse().ok()?),
        ),
        None => (raw, None),
    };
    let path = if path.starts_with("file://") {
        url::Url::parse(path).ok()?.to_file_path().ok()?
    } else {
        root.join(path)
    };
    let path = match remote_root.and_then(|remote| path.strip_prefix(remote).ok()) {
        Some(relative) => root.join(relative),
        None => path,
    };
    let absolute = path.canonicalize().ok()?;
    let path = absolute
        .strip_prefix(root.canonicalize().ok()?)
        .ok()?
        .to_owned();
    absolute.is_file().then_some(Location { path, line })
}

// Map the logical line back to grid cells, including soft wraps and wide glyphs.
pub fn at(
    cells: &[Cell],
    columns: usize,
    row: usize,
    col: usize,
    root: &Path,
    remote_root: Option<&Path>,
) -> Option<Link> {
    if col >= columns {
        return None;
    }
    let index = row * columns + col;
    let hit = cells.get(index)?;
    let mut start = index;
    let mut end = index + 1;
    let adjacent = |left: usize| {
        cells[left].column + 1 < columns || cells[left].flags.contains(CellFlags::WRAPLINE)
    };
    if let Some(uri) = &hit.hyperlink {
        while start > 0 && adjacent(start - 1) && cells[start - 1].hyperlink.as_ref() == Some(uri) {
            start -= 1;
        }
        while end < cells.len() && adjacent(end - 1) && cells[end].hyperlink.as_ref() == Some(uri) {
            end += 1;
        }
        let target = location(root, remote_root, uri)
            .map(Target::File)
            .or_else(|| {
                url::Url::parse(uri)
                    .is_ok()
                    .then(|| Target::Url(uri.clone()))
            })?;
        return Some(Link {
            cells: start..end,
            target,
        });
    }
    while start > 0 && adjacent(start - 1) {
        start -= 1;
    }
    while end < cells.len() && adjacent(end - 1) {
        end += 1;
    }
    let mut text = String::new();
    let mut offsets = Vec::with_capacity(end - start + 1);
    for cell in &cells[start..end] {
        offsets.push(text.len());
        text.push_str(&cell.text);
    }
    offsets.push(text.len());
    let byte = if hit.flags.contains(CellFlags::WIDE_CHAR_SPACER) {
        offsets[index - start].saturating_sub(1)
    } else {
        offsets[index - start]
    };
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\[[^\]]+\]\((?:<([^>]+)>|([^()]+))\)|`([^`]+)`|"([^"]+)"|'([^']+)'|([^\s()`"'<>\[\]]+)"#).unwrap()
    });
    let token = TOKENS
        .captures_iter(&text)
        .find(|c| c.get(0).is_some_and(|m| m.range().contains(&byte)))?;
    let matched = token.get(0)?;
    let value = token.iter().skip(1).flatten().next()?.as_str();
    let value = value.trim_end_matches([',', ';', ':', '.']);
    let target = location(root, remote_root, value)?;
    let first = offsets.partition_point(|&b| b < matched.start());
    let last = offsets.partition_point(|&b| b < matched.end());
    Some(Link {
        cells: start + first..start + last,
        target: Target::File(target),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_links_across_soft_wraps_and_resolves_project_locations() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("lib.rs"), "").unwrap();
        std::fs::write(root.join("my file.rs"), "").unwrap();
        let remote = Path::new("/srv/rcli/workspaces/example-123");
        for (text, name, line) in [
            ("lib.rs", "lib.rs", None),
            ("lib.rs:42:5", "lib.rs", Some(42)),
            ("lib.rs:3-7", "lib.rs", Some(3)),
            ("[source](<my file.rs#L8>)", "my file.rs", Some(8)),
            (
                "file:///srv/rcli/workspaces/example-123/my%20file.rs:12",
                "my file.rs",
                Some(12),
            ),
        ] {
            let columns = 5;
            let mut cells: Vec<_> = text
                .chars()
                .enumerate()
                .map(|(i, c)| Cell {
                    column: i % columns,
                    row: i / columns,
                    text: c.to_string(),
                    flags: if i % columns == columns - 1 {
                        CellFlags::WRAPLINE
                    } else {
                        CellFlags::empty()
                    },
                    foreground: 0,
                    background: 0,
                    selected: false,
                    hyperlink: None,
                })
                .collect();
            for i in 0..cells.len() {
                let link = at(
                    &cells,
                    columns,
                    i / columns,
                    i % columns,
                    root,
                    Some(remote),
                )
                .unwrap();
                assert_eq!(link.cells, 0..cells.len());
                assert_eq!(
                    link.target,
                    Target::File(Location {
                        path: name.into(),
                        line
                    })
                );
            }
            cells[0].hyperlink = Some("lib.rs#L7".into());
            let explicit = at(&cells, columns, 0, 0, root, None).unwrap();
            assert_eq!(
                explicit.target,
                Target::File(Location {
                    path: "lib.rs".into(),
                    line: Some(7)
                })
            );
        }
        assert!(location(root, None, "missing.rs:1").is_none());
        assert!(location(root, None, "../").is_none());
    }
}
