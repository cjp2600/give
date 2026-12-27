//! Responses on VPS with a local, offline-readable SQLite cache.
pub use crate::response_cache::Store;
use anyhow::Result;
use rusqlite::OptionalExtension;

pub fn store() -> Option<Store> {
    Some(Store::new(
        crate::recent::store()?.parent()?.to_owned(),
        None,
    ))
}

/// Where a reply came from, as shown beside its title.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Origin {
    pub agent: String,
    pub session: String,
    /// The project root the reply was read in, if one was open.
    pub project: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedReply {
    pub id: i64,
    pub title: String,
    pub origin: Origin,
    pub markdown: String,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
}

/// A row of the list: the reply without its whole text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub id: i64,
    pub title: String,
    pub origin: Origin,
    pub created_at: i64,
    /// A line of the text around the first match, or its beginning.
    pub excerpt: String,
}

/// The title offered when saving: the local date and time, the agent and the session.
pub fn default_title(origin: &Origin, now: chrono::DateTime<chrono::Local>) -> String {
    let mut parts = vec![now.format("%Y-%m-%d %H:%M").to_string()];
    for part in [&origin.agent, &origin.session] {
        let part = part.trim();
        if !part.is_empty() && !parts.iter().any(|p| p == part) {
            parts.push(part.to_owned());
        }
    }
    parts.join(" · ")
}

/// Full date and time for the reader.
pub fn display_time(created_at: i64) -> String {
    local_time(created_at)
        .map(|time| time.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

pub struct DayGroup {
    pub title: String,
    pub range: std::ops::Range<usize>,
}

// Project and search filters already ran in SQLite. Keep its precise ordering
// and the original indices used by the list's rename and delete actions.
pub fn day_groups(rows: &[Summary], today: chrono::NaiveDate) -> Vec<DayGroup> {
    let mut groups: Vec<DayGroup> = Vec::new();
    let mut previous = None;
    for (index, row) in rows.iter().enumerate() {
        let day = local_time(row.created_at).map(|date| date.date_naive());
        if index > 0 && previous == day {
            groups.last_mut().unwrap().range.end = index + 1;
        } else {
            let title = match day {
                Some(date) if date == today => "Today".into(),
                Some(date) if Some(date) == today.pred_opt() => "Yesterday".into(),
                Some(date) => date.format("%B %-d, %Y").to_string(),
                None => "Unknown date".into(),
            };
            groups.push(DayGroup {
                title,
                range: index..index + 1,
            });
            previous = day;
        }
    }
    groups
}

fn local_time(created_at: i64) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::TimeZone as _;
    chrono::Local.timestamp_opt(created_at, 0).single()
}

pub fn list_time(created_at: i64) -> String {
    local_time(created_at)
        .map(|time| time.format("%H:%M").to_string())
        .unwrap_or_default()
}

pub(crate) fn clean_title(title: &str) -> Result<String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    anyhow::ensure!(!title.is_empty(), "Enter a name");
    Ok(title)
}

/// Keeps `markdown` under `title`; returns its id.
pub fn save(file: &Store, title: &str, origin: &Origin, markdown: &str) -> Result<i64> {
    let title = clean_title(title)?;
    anyhow::ensure!(!markdown.trim().is_empty(), "The reply is empty");
    file.create(origin, &title, markdown)
}

pub fn rename(file: &Store, id: i64, title: &str) -> Result<String> {
    file.change(id, "rename", Some(&clean_title(title)?), None)
}
pub fn update(file: &Store, id: i64, markdown: &str) -> Result<()> {
    anyhow::ensure!(!markdown.trim().is_empty(), "The response is empty");
    file.change(id, "update", None, Some(markdown)).map(|_| ())
}
pub fn delete(file: &Store, id: i64) -> Result<()> {
    file.change(id, "delete", None, None).map(|_| ())
}

pub fn get(file: &Store, id: i64) -> Result<Option<SavedReply>> {
    let connection = file.open()?;
    Ok(connection
        .query_row(
            "SELECT id, title, agent, session, project, markdown, created_at
             FROM responses WHERE id = ?1",
            [id],
            |row| {
                Ok(SavedReply {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    origin: Origin {
                        agent: row.get(2)?,
                        session: row.get(3)?,
                        project: row.get(4)?,
                    },
                    markdown: row.get(5)?,
                    created_at: row.get(6)?,
                })
            },
        )
        .optional()?)
}

/// Saved replies, newest first. A query keeps those whose title or text contains
/// every one of its words, ignoring case.
pub fn list(file: &Store, query: &str) -> Result<Vec<Summary>> {
    list_project(file, query, None)
}

pub fn list_project(file: &Store, query: &str, project: Option<&str>) -> Result<Vec<Summary>> {
    let mut words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let connection = file.open()?;
    let mut sql = String::from(
        "SELECT id, title, agent, session, project, created_at, markdown
         FROM responses",
    );
    for index in 0..words.len() {
        sql.push_str(if index == 0 { " WHERE " } else { " AND " });
        sql.push_str(&format!("instr(search, ?{}) > 0", index + 1));
    }
    if let Some(project) = project {
        sql.push_str(if words.is_empty() {
            " WHERE project=?"
        } else {
            " AND project=?"
        });
        words.push(project.to_owned());
    }
    sql.push_str(" ORDER BY created_at DESC, nanos DESC, id DESC");
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(words.iter()), |row| {
        let markdown: String = row.get(6)?;
        Ok(Summary {
            id: row.get(0)?,
            title: row.get(1)?,
            origin: Origin {
                agent: row.get(2)?,
                session: row.get(3)?,
                project: row.get(4)?,
            },
            created_at: row.get(5)?,
            excerpt: excerpt(&markdown, words.first().map(String::as_str)),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// About a line of `markdown` on one line: around the first match of `word`, or
/// from the first non-empty line.
fn excerpt(markdown: &str, word: Option<&str>) -> String {
    const BEFORE: usize = 40;
    const LENGTH: usize = 160;
    let flat: Vec<char> = markdown
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let start = word
        .and_then(|word| {
            let lower: Vec<char> = flat.iter().flat_map(|c| c.to_lowercase()).collect();
            // Lowercasing can change the length of a few characters; only use a
            // position that still lines up.
            if lower.len() != flat.len() {
                return None;
            }
            let word: Vec<char> = word.chars().collect();
            lower
                .windows(word.len().max(1))
                .position(|w| w == word.as_slice())
        })
        .map(|at| at.saturating_sub(BEFORE))
        .unwrap_or(0);
    let end = (start + LENGTH).min(flat.len());
    let mut text: String = flat[start..end].iter().collect();
    if start > 0 {
        text.insert(0, '…');
    }
    if end < flat.len() {
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn fixture(dir: &std::path::Path) -> Store {
        Store::new(
            dir.to_owned(),
            Some(
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/response_fixture.py"),
            ),
        )
    }
    fn origin() -> Origin {
        Origin {
            agent: "Claude".into(),
            session: "give-1".into(),
            project: "/tmp".into(),
        }
    }

    #[test]
    fn group_filtered_rows_by_local_calendar_day() {
        let rows = [
            (2026, 1, 2, 15),
            (2026, 1, 2, 0),
            (2026, 1, 1, 23),
            (2025, 12, 29, 12),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (year, month, day, hour))| Summary {
            id: index as i64,
            title: String::new(),
            origin: origin(),
            excerpt: String::new(),
            created_at: chrono::Local
                .with_ymd_and_hms(year, month, day, hour, 0, 0)
                .unwrap()
                .timestamp(),
        })
        .collect::<Vec<_>>();
        let today = chrono::NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let groups = day_groups(&rows, today);
        assert_eq!(
            groups.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(),
            ["Today", "Yesterday", "December 29, 2025"]
        );
        assert_eq!(groups[0].range, 0..2);
        assert_eq!(groups[1].range, 2..3);
        assert_eq!(list_time(rows[1].created_at), "00:00");
        assert_eq!(day_groups(&rows[2..], today)[0].title, "Yesterday");
        assert!(day_groups(&[], today).is_empty());
    }

    #[test]
    fn saves_lists_searches_renames_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let file = fixture(dir.path());
        let first = save(
            &file,
            "  Deploy   plan ",
            &Origin {
                project: dir.path().display().to_string(),
                ..origin()
            },
            "# Шаги\nЗапустить МИГРАЦИЮ",
        )
        .unwrap();
        let second = save(
            &file,
            "Notes",
            &Origin {
                project: dir.path().display().to_string(),
                ..origin()
            },
            "Nothing to see",
        )
        .unwrap();

        let all = list(&file, "").unwrap();
        assert_eq!(
            all.iter().map(|s| s.id).collect::<Vec<_>>(),
            [second, first]
        );
        assert_eq!(all[1].title, "Deploy plan");
        assert_eq!(all[1].origin.project, "test-id");
        assert_eq!(all[1].origin.agent, "Claude");

        // Case is ignored beyond ASCII, in titles and text, and every word must match.
        let found = list(&file, "миграцию").unwrap();
        assert_eq!(found.iter().map(|s| s.id).collect::<Vec<_>>(), [first]);
        assert!(found[0].excerpt.contains("МИГРАЦИЮ"));
        assert_eq!(list(&file, "DEPLOY шаги").unwrap().len(), 1);
        assert!(list(&file, "deploy nothing").unwrap().is_empty());
        // Wildcards are plain text.
        assert!(list(&file, "%").unwrap().is_empty());

        assert_eq!(rename(&file, first, "Релиз").unwrap(), "Релиз");
        assert_eq!(list(&file, "релиз").unwrap().len(), 1);
        assert!(list(&file, "deploy").unwrap().is_empty());
        assert_eq!(list(&file, "миграцию").unwrap().len(), 1);
        assert!(rename(&file, first, "   ").is_err());

        let reply = get(&file, first).unwrap().unwrap();
        assert_eq!(reply.title, "Релиз");
        assert_eq!(reply.markdown, "# Шаги\nЗапустить МИГРАЦИЮ");

        update(&file, first, "Новый текст").unwrap();
        assert_eq!(list(&file, "НОВЫЙ").unwrap().len(), 1);
        assert!(list(&file, "миграцию").unwrap().is_empty());
        delete(&file, first).unwrap();
        assert!(get(&file, first).unwrap().is_none());
        assert!(rename(&file, first, "Gone").is_err());
        assert_eq!(list(&file, "").unwrap().len(), 1);
    }

    #[test]
    fn rejects_empty_replies() {
        let dir = tempfile::tempdir().unwrap();
        assert!(save(&fixture(dir.path()), "Title", &origin(), " \n").is_err());
    }

    #[test]
    fn default_title_names_the_time_agent_and_session() {
        let now = chrono::Local
            .with_ymd_and_hms(2026, 12, 24, 9, 5, 0)
            .unwrap();
        assert_eq!(
            default_title(&origin(), now),
            "2026-12-24 09:05 · Claude · give-1"
        );
        let same = Origin {
            session: "Claude".into(),
            ..origin()
        };
        assert_eq!(default_title(&same, now), "2026-12-24 09:05 · Claude");
        assert_eq!(default_title(&Origin::default(), now), "2026-12-24 09:05");
    }

    #[test]
    fn excerpt_centers_on_the_match() {
        let text = format!("{} needle {}", "a ".repeat(100), "b ".repeat(100));
        let line = excerpt(&text, Some("needle"));
        assert!(line.starts_with('…') && line.ends_with('…') && line.contains("needle"));
        assert_eq!(excerpt("short\n\n text", None), "short text");
    }
}
