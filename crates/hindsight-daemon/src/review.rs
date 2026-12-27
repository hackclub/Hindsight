//! Reading what an agent changed counts as reviewing it.
//!
//! Many agents show their changes where the editor extension can't see a diff: Cursor's
//! inline Keep/Undo, Antigravity's review pane, or none at all (Claude Code and Codex
//! editing with their changes accepted). So the extension also says when you spent a while
//! reading a file, scrolling or clicking in it (a `read` report, see `crate::editor`). That
//! is a review only if an agent edited the file since you last reviewed it: each agent edit
//! a hook reports is remembered here, by a keyed hash of the file's normalized path, and
//! the first review of the file afterwards takes it.
//!
//! **Privacy:** only the hash and the time of the edit are kept, locally, for at most
//! [`KEEP_HOURS`]. Reading a file no agent edited records nothing.

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use hindsight_core::privacy::Hasher;

use crate::db::Db;

const PREFIX: &str = "agent_edit:";
/// An agent edit can be reviewed for this long; after that it's forgotten.
pub const KEEP_HOURS: i64 = 24;

/// `path` as one string however a tool wrote it: absolute (joined to `cwd` if it's
/// relative), `.` and `..` resolved, one kind of separator, and on Windows in lower case
/// with no `\\?\` prefix, since its file names ignore case and tools disagree on a drive
/// letter's.
pub fn normalize(path: &str, cwd: Option<&str>, windows: bool) -> Option<String> {
    let (sep, other) = if windows { ('\\', '/') } else { ('/', '\\') };
    let clean = |s: &str| {
        let s = s.trim();
        if windows {
            s.replace(other, "\\")
        } else {
            s.to_string()
        }
    };
    let mut p = clean(path);
    if windows {
        if let Some(rest) = p.strip_prefix(r"\\?\") {
            p = rest.to_string();
        }
        // `/c:/x`, as a URI path writes it.
        let b = p.as_bytes();
        if b.len() >= 3 && b[0] == b'\\' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            p.remove(0);
        }
    }
    if p.is_empty() {
        return None;
    }
    let absolute = if windows {
        let b = p.as_bytes();
        p.starts_with(r"\\") || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
    } else {
        p.starts_with('/')
    };
    if !absolute {
        let base = normalize(cwd?, None, windows)?;
        p = format!("{base}{sep}{p}");
    }
    let unc = windows && p.starts_with(r"\\");
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split(sep) {
        match part {
            "" | "." => {}
            ".." => {
                if parts.len() > 1 || (!windows && !parts.is_empty()) {
                    parts.pop();
                }
            }
            part => parts.push(part),
        }
    }
    let joined = parts.join(&sep.to_string());
    let out = match (windows, unc) {
        (true, true) => format!(r"\\{joined}"),
        (true, false) => joined,
        (false, _) => format!("/{joined}"),
    };
    Some(if windows { out.to_lowercase() } else { out })
}

fn key(hasher: &Hasher, file: &str) -> String {
    format!("{PREFIX}{}", hasher.hash(file))
}

/// An agent edited `path` (as its tool call names it, relative to `cwd` or absolute).
pub fn note_agent_edit(
    db: &Db,
    hasher: &Hasher,
    path: &str,
    cwd: Option<&str>,
    now: DateTime<Utc>,
) -> Result<()> {
    let Some(file) = normalize(path, cwd, cfg!(windows)) else {
        return Ok(());
    };
    db.kv_delete_prefix_before(PREFIX, now - Duration::hours(KEEP_HOURS))?;
    db.kv_set_ms(&key(hasher, &file), now)
}

/// The agent's edit of `path` (absolute, as the editor names it) that you haven't reviewed yet,
/// if there is one. Reading it now reviews it: once that is recorded, [`reviewed`] forgets it.
pub fn agent_edit(
    db: &Db,
    hasher: &Hasher,
    path: &str,
    now: DateTime<Utc>,
) -> Result<Option<String>> {
    let Some(file) = normalize(path, None, cfg!(windows)) else {
        return Ok(None);
    };
    let key = key(hasher, &file);
    let edited = db.kv_get_ms(&key)?;
    let fresh = edited.is_some_and(|at| at >= now - Duration::hours(KEEP_HOURS));
    Ok(fresh.then_some(key))
}

/// Forget an edit [`agent_edit`] gave.
pub fn reviewed(db: &Db, edit: &str) -> Result<()> {
    db.kv_delete(edit)
}

/// Whether an agent edited `path` since you last reviewed it, which you now have.
#[cfg(test)]
pub fn take_agent_edit(db: &Db, hasher: &Hasher, path: &str, now: DateTime<Utc>) -> Result<bool> {
    let edit = agent_edit(db, hasher, path, now)?;
    if let Some(edit) = &edit {
        reviewed(db, edit)?;
    }
    Ok(edit.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_compared_however_a_tool_wrote_them() {
        let win = |p, cwd| normalize(p, cwd, true);
        let editor = win(r"c:\Users\me\code\app\src\lib.rs", None);
        assert_eq!(editor.as_deref(), Some(r"c:\users\me\code\app\src\lib.rs"));
        for same in [
            r"C:\Users\me\code\app\src\lib.rs",
            "C:/Users/me/code/app/src/lib.rs",
            "/c:/Users/me/code/app/src/lib.rs",
            r"\\?\C:\Users\me\code\app\src\lib.rs",
            r"C:\Users\me\code\app\src\..\src\.\lib.rs",
        ] {
            assert_eq!(win(same, None), editor, "{same}");
        }
        // Codex's patches name files relative to where it runs.
        assert_eq!(win("src/lib.rs", Some(r"C:\Users\me\code\app")), editor);
        assert_eq!(win("src/lib.rs", None), None);
        assert_eq!(win("", Some(r"C:\x")), None);
        assert_eq!(
            win(r"\\server\share\a\..\b.rs", None).as_deref(),
            Some(r"\\server\share\b.rs")
        );
        assert_eq!(win(r"C:\..\x.rs", None).as_deref(), Some(r"c:\x.rs"));

        let unix = |p, cwd| normalize(p, cwd, false);
        assert_eq!(
            unix("/home/Me/app/./src/../a.rs", None).as_deref(),
            Some("/home/Me/app/a.rs")
        );
        assert_eq!(
            unix("a.rs", Some("/home/Me/app/")).as_deref(),
            Some("/home/Me/app/a.rs")
        );
        assert_eq!(unix("/../a.rs", None).as_deref(), Some("/a.rs"));
    }

    #[test]
    fn reading_a_file_reviews_the_agents_edit_once() {
        let db = Db::open_in_memory().unwrap();
        let h = Hasher::new([3; 32]);
        let now = Utc::now();
        let (cwd, file) = if cfg!(windows) {
            (r"C:\code\app", r"c:\code\app\src\lib.rs")
        } else {
            ("/code/app", "/code/app/src/lib.rs")
        };
        // Nothing edited it: reading it is no review.
        assert!(!take_agent_edit(&db, &h, file, now).unwrap());
        note_agent_edit(&db, &h, "src/lib.rs", Some(cwd), now).unwrap();
        assert!(take_agent_edit(&db, &h, file, now).unwrap());
        // Reviewed already, until the agent changes it again.
        assert!(!take_agent_edit(&db, &h, file, now).unwrap());
        note_agent_edit(&db, &h, file, None, now).unwrap();
        assert!(take_agent_edit(&db, &h, file, now).unwrap());
        // An edit from long ago has been forgotten.
        let then = now - Duration::hours(KEEP_HOURS + 1);
        note_agent_edit(&db, &h, file, None, then).unwrap();
        assert!(!take_agent_edit(&db, &h, file, now).unwrap());
        // ...and is cleared out by the next edit.
        note_agent_edit(&db, &h, file, None, then).unwrap();
        note_agent_edit(&db, &h, "other.rs", Some(cwd), now).unwrap();
        assert!(db
            .kv_get(&key(&h, &normalize(file, None, cfg!(windows)).unwrap()))
            .unwrap()
            .is_none());
    }
}
