//! Telling typing apart from everything else that changes a document, for the Zed language
//! server (`crate::lsp`). The same rules as the VS Code extension's
//! `adapters/vscode/src/typing.ts` and `EditBatch`, so an hour typed in either editor counts
//! the same.
//!
//! [`LineTracker`] goes one step further and remembers which lines you typed, so a commit
//! can tell your lines from the agent's (see `claim_typed_lines` in `crate::db`).

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};

use crate::editor::{EditorReport, ReportKind};

/// One change in a document edit: what was inserted, and how many characters it replaced.
#[derive(Debug, Clone, Copy)]
pub struct Change<'a> {
    pub text: &'a str,
    pub replaced: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// Keystrokes that changed the document.
    pub typed: u32,
    /// Characters changed some other way: pasted, completed, formatted, or rewritten from
    /// outside (the agent editing an open file).
    pub other: u32,
    /// Of `typed`, the keystrokes that only deleted (Backspace, Delete, deleting a word).
    pub deleted: u32,
}

/// A keystroke inserts at most this many visible characters: a letter, an auto-closed pair
/// like `()`, or Enter with its indentation.
pub const KEYSTROKE_MAX_CHARS: usize = 2;
/// The same keystroke again this soon is likely the key auto-repeating...
pub const REPEAT_GAP_MS: i64 = 150;
/// ...so only this many in a row count. Enough for `///` or `===`, not a held key.
pub const REPEAT_ALLOWED: u32 = 3;

pub fn visible_len(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

/// Whether one document edit looks like a single keystroke (on any number of cursors).
pub fn is_keystroke(changes: &[Change]) -> bool {
    !changes.is_empty()
        && changes
            .iter()
            .all(|c| visible_len(c.text) <= KEYSTROKE_MAX_CHARS)
}

/// Whether a keystroke only deleted: every change removes text and inserts nothing.
pub fn is_deletion(changes: &[Change]) -> bool {
    !changes.is_empty() && changes.iter().all(|c| c.text.is_empty() && c.replaced > 0)
}

/// What a keystroke did, ignoring where: two presses of the same key match.
fn signature(changes: &[Change]) -> String {
    let mut sig = String::new();
    for (i, c) in changes.iter().enumerate() {
        if i > 0 {
            sig.push('\0');
        }
        if c.replaced > 0 {
            sig.push('⌫');
        }
        let mut blank = false;
        for ch in c.text.chars() {
            if ch == ' ' || ch == '\t' {
                if !blank {
                    sig.push(' ');
                }
                blank = true;
            } else {
                sig.push(ch);
                blank = false;
            }
        }
    }
    sig
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Classifies document edits one at a time, remembering the last keystroke to spot a key
/// held down. One per document.
#[derive(Debug, Default)]
pub struct KeystrokeCounter {
    last: Option<String>,
    last_at: i64,
    run: u32,
}

impl KeystrokeCounter {
    /// What `changes`, made at `at` (unix ms), add.
    pub fn add(&mut self, changes: &[Change], at: i64) -> Counts {
        if changes.is_empty() {
            return Counts::default();
        }
        if !is_keystroke(changes) {
            self.last = None;
            let other = changes
                .iter()
                .map(|c| c.text.chars().count() + c.replaced)
                .sum();
            return Counts {
                other: count(other),
                ..Counts::default()
            };
        }
        let sig = signature(changes);
        if self.last.as_deref() == Some(sig.as_str()) && at - self.last_at <= REPEAT_GAP_MS {
            self.run += 1;
        } else {
            self.run = 1;
        }
        self.last = Some(sig);
        self.last_at = at;
        let typed = u32::from(self.run <= REPEAT_ALLOWED);
        Counts {
            typed,
            other: 0,
            deleted: if is_deletion(changes) { typed } else { 0 },
        }
    }
}

/// A line is reported as typed only if at least this share of it was typed (as a fraction):
/// the rest pasted, completed or written by the agent.
const TYPED_SHARE_MIN: (u64, u64) = (1, 2);
/// Longest line reported; longer ones are minified or generated, not typed.
pub const MAX_TYPED_LINE_CHARS: usize = 2_000;
/// Most lines reported for one document at a time; the rest go next time.
pub const MAX_TYPED_LINES: usize = 1_000;

/// One change to a document, located by line: lines `start_line..=end_line` of the
/// document as it was are replaced, from somewhere in the first to somewhere in the last.
#[derive(Debug, Clone, Copy)]
pub struct LineEdit<'a> {
    pub start_line: usize,
    pub end_line: usize,
    pub text: &'a str,
    /// Characters it replaced.
    pub replaced: usize,
    /// Visible characters the first line keeps before the change, and the last line keeps
    /// after it, when the editor can tell. They decide how a line split in two shares what
    /// was known about it; without them the second half starts with nothing known.
    pub around: Option<(usize, usize)>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct LineState {
    /// Visible characters typed into the line, and put there some other way.
    typed: u64,
    other: u64,
    /// A hash of the text last reported for this line.
    sent: Option<u64>,
}

impl LineState {
    fn is_typed(&self) -> bool {
        let (num, den) = TYPED_SHARE_MIN;
        self.typed > 0 && self.typed * den >= (self.typed + self.other) * num
    }
}

/// Which lines of one document you typed. Every change to the document goes through
/// [`Self::apply`], typed or not, so lines keep their history as lines above them come
/// and go. A line nothing is known about (it was there before the editor opened the file)
/// is never reported.
#[derive(Debug, Default)]
pub struct LineTracker {
    lines: BTreeMap<usize, LineState>,
}

fn text_hash(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

impl LineTracker {
    /// Apply one change. `typed`: it was a counted keystroke (see [`KeystrokeCounter`]).
    pub fn apply(&mut self, e: &LineEdit, typed: bool) {
        let (s, end) = (e.start_line, e.end_line.max(e.start_line));
        let pieces: Vec<&str> = e.text.split('\n').collect();
        let k = pieces.len() - 1;

        // The lines it replaced become one, minus what it removed, in proportion: the
        // characters removed could be typed ones or not.
        let mut replaced = self.lines.split_off(&s);
        let below = replaced.split_off(&(end + 1));
        let mut merged = LineState {
            sent: replaced.get(&s).and_then(|l| l.sent),
            ..LineState::default()
        };
        for l in replaced.values() {
            merged.typed += l.typed;
            merged.other += l.other;
        }
        let total = merged.typed + merged.other;
        let removed = e.replaced as u64;
        // Removing nothing from nothing lands here too, so `total` is never 0 below.
        if removed >= total {
            (merged.typed, merged.other) = (0, 0);
        } else {
            let (t, o) = (merged.typed, merged.other);
            merged.typed -= removed * t / total;
            merged.other -= removed * o / total;
        }

        // A line split in two shares what is known about it by how much of it each half
        // keeps.
        let mut head = merged;
        let mut tail = LineState::default();
        if k > 0 {
            if let Some((pre, suf)) = e.around.filter(|(p, s)| p + s > 0) {
                let (pre, suf) = (pre as u64, suf as u64);
                tail.typed = merged.typed * suf / (pre + suf);
                tail.other = merged.other * suf / (pre + suf);
                head.typed -= tail.typed;
                head.other -= tail.other;
            }
        }
        let mut put = |line: usize, mut st: LineState, piece: &str| {
            let v = visible_len(piece) as u64;
            if typed {
                st.typed += v;
            } else {
                st.other += v;
            }
            if st.typed + st.other > 0 {
                self.lines.insert(line, st);
            }
        };
        put(s, head, pieces[0]);
        for (i, piece) in pieces.iter().enumerate().take(k).skip(1) {
            put(s + i, LineState::default(), piece);
        }
        if k > 0 {
            put(s + k, tail, pieces[k]);
        }

        // Lines below move up or down.
        let delta = k as i64 - (end - s) as i64;
        for (line, st) in below {
            let moved = line as i64 + delta;
            if moved >= 0 {
                self.lines.insert(moved as usize, st);
            }
        }
    }

    /// Forget everything: the whole document was replaced.
    pub fn clear(&mut self) {
        self.lines.clear();
    }

    /// Nothing is known about any line.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// The text of lines you mostly typed, trimmed, that changed since they were last
    /// reported, marking them reported. `line(i)` is line `i` of the document now.
    pub fn take_typed<'t>(&mut self, line: impl Fn(usize) -> Option<&'t str>) -> Vec<String> {
        let mut out = Vec::new();
        for (&i, st) in self.lines.iter_mut() {
            if out.len() >= MAX_TYPED_LINES {
                break;
            }
            if !st.is_typed() {
                continue;
            }
            let Some(text) = line(i).and_then(crate::hook::tracked_line) else {
                continue;
            };
            if text.chars().count() > MAX_TYPED_LINE_CHARS {
                continue;
            }
            let h = text_hash(text);
            if st.sent != Some(h) {
                st.sent = Some(h);
                out.push(text.to_string());
            }
        }
        out
    }
}

#[derive(Debug)]
struct Pending {
    file: Option<String>,
    workspace: Option<String>,
    typed: u32,
    other: u32,
    deleted: u32,
    ts: i64,
}

/// Edits since the last flush, one entry per document.
#[derive(Debug, Default)]
pub struct EditBatch {
    pending: HashMap<String, Pending>,
}

impl EditBatch {
    pub fn add(
        &mut self,
        key: &str,
        file: Option<&str>,
        workspace: Option<&str>,
        c: Counts,
        at: i64,
    ) {
        if c.typed == 0 && c.other == 0 {
            return;
        }
        let p = self
            .pending
            .entry(key.to_string())
            .or_insert_with(|| Pending {
                file: file.map(str::to_string),
                workspace: workspace.map(str::to_string),
                typed: 0,
                other: 0,
                deleted: 0,
                ts: at,
            });
        p.typed = p.typed.saturating_add(c.typed);
        p.other = p.other.saturating_add(c.other);
        p.deleted = p.deleted.saturating_add(c.deleted);
        p.ts = at;
    }

    /// Reports for everything pending, emptying the batch. A document where nothing was
    /// typed (a paste on its own, the agent rewriting an open file) is dropped: only typing
    /// shows someone was at the keyboard.
    /// `app` is the editor they were typed in, by its shown name, if it has one.
    pub fn drain(&mut self, app: Option<&str>) -> Vec<EditorReport> {
        self.pending
            .drain()
            .filter(|(_, p)| p.typed > 0)
            .map(|(_, p)| EditorReport {
                kind: ReportKind::Edit,
                ts: Some(p.ts),
                file: p.file,
                workspace: p.workspace,
                typed_chars: p.typed,
                other_chars: p.other,
                deleted_keys: Some(p.deleted),
                app: app.map(str::to_string),
                lines: Vec::new(),
            })
            .collect()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ins(text: &str) -> Change<'_> {
        Change { text, replaced: 0 }
    }

    #[test]
    fn a_letter_an_auto_closed_pair_and_enter_are_keystrokes() {
        assert!(is_keystroke(&[ins("a")]));
        assert!(is_keystroke(&[ins("()")]));
        assert!(is_keystroke(&[ins("\n        ")]));
        assert!(is_keystroke(&[Change {
            text: "",
            replaced: 1
        }]));
        assert!(!is_keystroke(&[ins("let x = 1;")]));
        assert!(!is_keystroke(&[]));
    }

    #[test]
    fn multiple_cursors_typing_count_once() {
        let mut k = KeystrokeCounter::default();
        let c = k.add(&[ins("x"), ins("x"), ins("x")], 0);
        assert_eq!(
            c,
            Counts {
                typed: 1,
                ..Counts::default()
            }
        );
    }

    #[test]
    fn pastes_and_completions_are_other() {
        let mut k = KeystrokeCounter::default();
        let c = k.add(
            &[Change {
                text: "println!",
                replaced: 3,
            }],
            0,
        );
        assert_eq!(
            c,
            Counts {
                other: 11,
                ..Counts::default()
            }
        );
    }

    #[test]
    fn backspace_delete_and_deleting_a_word_are_deletions() {
        let del = |replaced| Change { text: "", replaced };
        let mut k = KeystrokeCounter::default();
        assert_eq!(k.add(&[del(1)], 0).deleted, 1);
        assert_eq!(k.add(&[del(6)], 1_000).deleted, 1);
        // On many cursors, once.
        assert_eq!(k.add(&[del(1), del(1)], 2_000).deleted, 1);
        // Typing over a selection replaces it: typing, not a deletion.
        let over = Change {
            text: "a",
            replaced: 4,
        };
        assert_eq!(
            k.add(&[over], 3_000),
            Counts {
                typed: 1,
                ..Counts::default()
            }
        );
        // A held Backspace counts as a held key does.
        let mut k = KeystrokeCounter::default();
        let deleted: u32 = (0..30).map(|i| k.add(&[del(1)], i * 33).deleted).sum();
        assert_eq!(deleted, REPEAT_ALLOWED);
        // A change that removes nothing deletes nothing.
        let cut = Change {
            text: "",
            replaced: 0,
        };
        assert!(!is_deletion(&[cut]));
    }

    #[test]
    fn a_held_key_counts_three_times() {
        let mut k = KeystrokeCounter::default();
        let typed: u32 = (0..30).map(|i| k.add(&[ins("a")], i * 33).typed).sum();
        assert_eq!(typed, REPEAT_ALLOWED);
        // The same key again after a pause is a new press.
        assert_eq!(k.add(&[ins("a")], 10_000).typed, 1);
        // Different keys in quick succession all count.
        let mut k = KeystrokeCounter::default();
        let typed: u32 = "abcdefgh"
            .chars()
            .enumerate()
            .map(|(i, ch)| {
                let s = ch.to_string();
                k.add(&[ins(&s)], i as i64 * 40).typed
            })
            .sum();
        assert_eq!(typed, 8);
    }

    /// Type `text` into line `line` one character at a time, a keystroke each.
    fn type_into(t: &mut LineTracker, line: usize, text: &str) {
        for ch in text.chars() {
            let s = ch.to_string();
            t.apply(
                &LineEdit {
                    start_line: line,
                    end_line: line,
                    text: &s,
                    replaced: 0,
                    around: None,
                },
                true,
            );
        }
    }

    fn insert(line: usize, text: &str) -> LineEdit<'_> {
        LineEdit {
            start_line: line,
            end_line: line,
            text,
            replaced: 0,
            around: Some((0, 0)),
        }
    }

    #[test]
    fn typed_lines_are_reported_once_until_they_change() {
        let mut t = LineTracker::default();
        type_into(&mut t, 0, "let total = price * count;");
        let now = |text: &'static str| move |i: usize| (i == 0).then_some(text);
        assert_eq!(
            t.take_typed(now("let total = price * count;")),
            ["let total = price * count;"]
        );
        assert!(t.take_typed(now("let total = price * count;")).is_empty());
        type_into(&mut t, 0, "amount");
        assert_eq!(
            t.take_typed(now("let total = price * amount;")),
            ["let total = price * amount;"]
        );
    }

    #[test]
    fn pasted_and_agent_written_lines_are_not_yours() {
        let mut t = LineTracker::default();
        // A paste of three lines: none of them typed.
        t.apply(
            &insert(0, "fn pasted_function() {\n    do_the_thing();\n}\n"),
            false,
        );
        let doc = ["fn pasted_function() {", "    do_the_thing();", "}", ""];
        assert!(t.take_typed(|i| doc.get(i).copied()).is_empty());

        // A line you typed, then rewritten by the agent: its own text now.
        let mut t = LineTracker::default();
        type_into(&mut t, 0, "let mine = compute(a, b);");
        t.apply(
            &LineEdit {
                start_line: 0,
                end_line: 0,
                text: "let theirs = compute_all(a, b, c);",
                replaced: 25,
                around: None,
            },
            false,
        );
        assert!(t
            .take_typed(|_| Some("let theirs = compute_all(a, b, c);"))
            .is_empty());

        // Typed a little, then accepted a long inline suggestion: not yours.
        let mut t = LineTracker::default();
        type_into(&mut t, 0, "let x");
        t.apply(&insert(0, " = suggested_by_the_editor(42);"), false);
        assert!(t
            .take_typed(|_| Some("let x = suggested_by_the_editor(42);"))
            .is_empty());

        // Typed most of it, completed a short name: yours.
        let mut t = LineTracker::default();
        type_into(&mut t, 0, "let value = ");
        t.apply(&insert(0, "compute"), false);
        type_into(&mut t, 0, "(left, right);");
        assert_eq!(
            t.take_typed(|_| Some("let value = compute(left, right);")),
            ["let value = compute(left, right);"]
        );
    }

    #[test]
    fn typed_lines_move_with_lines_added_and_removed_above() {
        let mut t = LineTracker::default();
        type_into(&mut t, 5, "let typed_here = 1;");
        // Three lines pasted above it, then the first two deleted.
        t.apply(&insert(0, "a\nb\nc\n"), false);
        t.apply(
            &LineEdit {
                start_line: 0,
                end_line: 2,
                text: "",
                replaced: 4,
                around: Some((0, 0)),
            },
            false,
        );
        let line = |i| (i == 6).then_some("let typed_here = 1;");
        assert_eq!(t.take_typed(line), ["let typed_here = 1;"]);
    }

    #[test]
    fn enter_at_the_end_of_a_typed_line_starts_a_fresh_one() {
        let mut t = LineTracker::default();
        type_into(&mut t, 0, "let first_line = 1;");
        // Enter, with indentation: the new line knows nothing yet.
        t.apply(
            &LineEdit {
                around: Some((16, 0)),
                ..insert(0, "\n    ")
            },
            true,
        );
        // Pasting into it doesn't make it yours.
        t.apply(&insert(1, "let pasted_line = 2;"), false);
        let doc = ["let first_line = 1;", "    let pasted_line = 2;"];
        assert_eq!(
            t.take_typed(|i| doc.get(i).copied()),
            ["let first_line = 1;"]
        );
    }

    #[test]
    fn a_typed_line_split_in_two_stays_yours() {
        let mut t = LineTracker::default();
        type_into(&mut t, 0, "let a_value = 1; let b_value = 2;");
        // Enter in the middle: both halves keep their share.
        t.apply(
            &LineEdit {
                around: Some((13, 13)),
                ..insert(0, "\n")
            },
            true,
        );
        let doc = ["let a_value = 1;", "let b_value = 2;"];
        assert_eq!(t.take_typed(|i| doc.get(i).copied()), doc);
    }

    #[test]
    fn a_file_with_nothing_typed_is_not_reported() {
        let mut b = EditBatch::default();
        b.add(
            "file:///a.rs",
            Some("/a.rs"),
            None,
            Counts {
                other: 400,
                ..Counts::default()
            },
            1,
        );
        b.add(
            "file:///b.rs",
            Some("/b.rs"),
            Some("/"),
            Counts {
                typed: 1,
                deleted: 1,
                ..Counts::default()
            },
            2,
        );
        b.add(
            "file:///b.rs",
            Some("/b.rs"),
            Some("/"),
            Counts {
                typed: 1,
                other: 9,
                deleted: 0,
            },
            3,
        );
        let out = b.drain(Some("Zed"));
        assert_eq!(out.len(), 1);
        let r = &out[0];
        assert_eq!(r.file.as_deref(), Some("/b.rs"));
        assert_eq!((r.typed_chars, r.other_chars, r.ts), (2, 9, Some(3)));
        assert_eq!(r.deleted_keys, Some(1));
        assert!(b.is_empty());
    }
}
