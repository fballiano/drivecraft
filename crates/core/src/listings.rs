//! The files of bisync: the file lists of each account (`*.path1.lst`,
//! `*.path2.lst`, their backups) and the lock file.
//!
//! DriveCraft gives bisync its own folder (`workdir`, `Settings::bisync_dir`).
//! Before, bisync used the default cache folder of rclone, which the user's
//! own rclone shares, and an uninstall could not remove the files.
//! `move_old_listings` moves the files of the DriveCraft accounts once.
//! Without them, bisync stops and asks for a resync, and for a provider
//! without modification times (`computer_wins`), a resync lets the local
//! copy win.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The first line of a bisync file list. rclone writes a time after it.
pub const HEADER: &str = "# bisync listing v1 from DriveCraft";

/// The base name of the bisync files of one account, as rclone makes it
/// (`bilib.SessionName`): the canonical local path, "..", and the canonical
/// remote (`Account::remote_fs`, for example "onedrive:" or
/// "s3:bucket/folder"). Example: `Users_me_DriveCraft_OneDrive..onedrive_`.
pub fn session_name(local_dir: &Path, remote_fs: &str) -> String {
    let local = local_dir.to_string_lossy();
    // rclone gives a Windows network folder \\server\share as \\?\UNC\server\share.
    let local = match local.strip_prefix(r"\\?\") {
        Some(rest) => rest.to_string(),
        None => match local.strip_prefix(r"\\") {
            Some(share) => format!(r"UNC\{share}"),
            None => local.to_string(),
        },
    };
    format!(
        "{}..{}",
        without_braces(canonical(&local)),
        without_braces(canonical(remote_fs))
    )
}

/// rclone's `bilib.StripHexString`: if the first `}` comes after the first
/// `{`, it removes the text from that `{` to that `}`.
fn without_braces(name: String) -> String {
    match (name.find('{'), name.find('}')) {
        (Some(open), Some(close)) if close > open => {
            format!("{}{}", &name[..open], &name[close + 1..])
        }
        _ => name,
    }
}

/// rclone's `bilib.CanonicalPath`: no separator at the start or the end, and
/// `_` for each white space, separator, `:`, `?`, and `*`.
fn canonical(path: &str) -> String {
    path.trim_matches(['\\', '/'])
        .chars()
        .map(|c| {
            if c.is_ascii_whitespace() || matches!(c, '\\' | '/' | ':' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// True when a bisync of `session` stopped with a critical error and left no
/// usable file lists. Then rclone renamed the lists to `*.lst-err` (rclone
/// v1.76 `cmd/bisync/operations.go`), and the next bisync stops with "must
/// run --resync". With backups (`*.lst-old`), `recover` uses them instead.
/// The files stay on disk, so this is also true after a restart.
pub fn aborted(dir: &Path, session: &str) -> bool {
    let file = |side: &str, ext: &str| dir.join(format!("{session}.{side}.{ext}"));
    let err = file("path1", "lst-err").exists() || file("path2", "lst-err").exists();
    let usable = |side: &str| file(side, "lst").exists() || file(side, "lst-old").exists();
    err && !(usable("path1") && usable("path2"))
}

/// True when the bisync of `session` has a lock file: a job runs, or a
/// job stopped without its end (`Engine::release_stale_lock`). A lock file
/// that DriveCraft cannot check counts as a lock.
pub fn locked(dir: &Path, session: &str) -> bool {
    !matches!(dir.join(format!("{session}.lck")).try_exists(), Ok(false))
}

/// The line of a file in a bisync file list, as rclone v1.76 writes it
/// (`cmd/bisync/listing.go`: `"%s %8d %s %s %s %q"`, the time in UTC with
/// nanoseconds). No hash: DriveCraft never compares by checksum, so rclone
/// ignores the hashes of the lists. None for a name that needs more than
/// `\"` and `\\` in Go quoting (control characters, white space other than
/// the space, invisible format characters): such a file keeps rclone's own
/// comparison.
pub fn listing_line(size: u64, time: jiff::Timestamp, path: &str) -> Option<String> {
    let unusual = |c: char| {
        c.is_control()
            || (c.is_whitespace() && c != ' ')
            || matches!(
                c,
                '\u{ad}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}'
                    | '\u{e000}'..='\u{f8ff}'
                    | '\u{feff}'
                    | '\u{fff0}'..='\u{ffff}'
            )
    };
    if path.is_empty() || path.chars().any(unusual) {
        return None;
    }
    let quoted = path.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("- {size:>8} - - {} \"{quoted}\"", list_time(time)))
}

fn list_time(time: jiff::Timestamp) -> String {
    let seconds = time.strftime("%Y-%m-%dT%H:%M:%S");
    format!("{seconds}.{:09}+0000", time.subsec_nanosecond())
}

/// Sets the time of files in the path1 list, when they have the size of
/// `versions`. The next sync then compares the file with that version.
pub fn set_times(
    dir: &Path,
    session: &str,
    versions: &HashMap<String, (u64, jiff::Timestamp)>,
) -> std::io::Result<()> {
    let file = dir.join(format!("{session}.path1.lst"));
    let text = fs::read_to_string(&file)?;
    let line = |line: &str| {
        let version = versions.get(&line_path(line.trim_end())?)?;
        let (size, time) = line_values(line)?;
        let old = line.split_once(" \"")?.0.split_whitespace().next_back()?;
        let other = size == version.0 && time != version.1;
        other.then(|| line.replacen(old, &list_time(version.1), 1))
    };
    let new: String = text
        .split_inclusive('\n')
        .map(|l| line(l).unwrap_or_else(|| l.to_string()))
        .collect();
    if new != text {
        craft_atomic::atomic_write(&file, new.as_bytes())?;
    }
    Ok(())
}

/// After a complete sync: the backups get the new lists. bisync keeps the
/// lists of the sync before there, and reads them after a failed sync: an old
/// line then looks like a change or a delete.
pub fn refresh_backups(dir: &Path, session: &str) -> std::io::Result<()> {
    for side in ["path2", "path1"] {
        let list = dir.join(format!("{session}.{side}.lst"));
        if list.exists() {
            let text = fs::read(&list)?;
            craft_atomic::atomic_write(&dir.join(format!("{session}.{side}.lst-old")), &text)?;
        }
    }
    Ok(())
}

/// Adds the lines of each side (path1, path2) to the lists and to their
/// backups, which bisync reads after a failed sync. False when the lists are
/// not there.
pub fn add_lines_everywhere(
    dir: &Path,
    session: &str,
    lines: &[Vec<String>; 2],
) -> std::io::Result<bool> {
    let mut added = false;
    for ext in ["lst-old", "lst"] {
        let [here, online] = ["path1", "path2"].map(|s| dir.join(format!("{session}.{s}.{ext}")));
        if here.exists() && online.exists() {
            add_lines(&online, &lines[1])?;
            add_lines(&here, &lines[0])?;
            added = ext == "lst";
        }
    }
    Ok(added)
}

/// Keeps only the lines of some files.
pub fn keep_lines(lines: &mut Vec<String>, keep: impl Fn(&String) -> bool) {
    lines.retain(|l| line_path(l).is_some_and(|p| keep(&p)));
}

/// Adds `new` to `lines`. A new line replaces the old line of the same file.
pub fn replace_lines(lines: &mut Vec<String>, new: Vec<String>) {
    let names: HashSet<String> = new.iter().filter_map(|l| line_path(l)).collect();
    lines.retain(|l| line_path(l).is_some_and(|p| !names.contains(&p)));
    lines.extend(new);
}

/// Adds `lines` (from `listing_line`) to the bisync file list `file`. A path
/// that the list has already keeps its line. Writes nothing when the list
/// does not exist. Returns the number of added lines.
pub fn add_lines(file: &Path, lines: &[String]) -> std::io::Result<usize> {
    let text = fs::read_to_string(file)?;
    // The quoted path is the end of each line.
    let name = |line: &str| line.find(" \"").map(|i| line[i + 1..].to_string());
    let known: std::collections::HashSet<String> = text.lines().filter_map(name).collect();
    let mut out = text.clone();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    let mut added = 0;
    for line in lines {
        if name(line).is_some_and(|n| !known.contains(&n)) {
            out.push_str(line);
            out.push('\n');
            added += 1;
        }
    }
    if added > 0 {
        craft_atomic::atomic_write(file, out.as_bytes())?;
    }
    Ok(added)
}

/// The size and modification time of `path` in the bisync file list `file`
/// (a name in either Unicode form). None when the list or the line does not
/// exist, or when DriveCraft cannot read the line.
pub fn entry(file: &Path, path: &str) -> Option<(u64, jiff::Timestamp)> {
    entries(file).remove(&crate::settings::nfc(path))
}

/// The size and modification time of each file in the bisync file list
/// `file`, by the NFC form of its path. Empty when the list does not exist.
/// It has the same limits as `entry`.
pub fn entries(file: &Path) -> HashMap<String, (u64, jiff::Timestamp)> {
    entries_of(&fs::read_to_string(file).unwrap_or_default())
}

/// The same for the text of a list.
pub fn entries_of(text: &str) -> HashMap<String, (u64, jiff::Timestamp)> {
    let mut out = HashMap::new();
    for line in text.lines() {
        if let (Some(path), Some(values)) = (line_path(line), line_values(line)) {
            out.entry(path).or_insert(values);
        }
    }
    out
}

/// The entries of a list after `add_lines`: an entry that exists stays.
pub fn with_lines<'a>(
    mut entries: HashMap<String, (u64, jiff::Timestamp)>,
    lines: impl Iterator<Item = &'a String>,
) -> HashMap<String, (u64, jiff::Timestamp)> {
    for (path, version) in lines.flat_map(|line| entries_of(line)) {
        entries.entry(path).or_insert(version);
    }
    entries
}

/// The folders in a bisync file list, in the NFC form.
pub fn folders(file: &Path) -> HashSet<String> {
    let text = fs::read_to_string(file).unwrap_or_default();
    let lines = text.lines().filter(|line| line.starts_with('d'));
    lines.filter_map(line_path).collect()
}

/// Gives the folder `from` the name `to` in all lists of a session, also in
/// the paths in it. Both are the exact names, with their Unicode form. Gives
/// the lists that changed, with their old text, for `undo_rename`. After an error,
/// no list is changed.
pub fn rename_folder(
    dir: &Path,
    session: &str,
    from: &str,
    to: &str,
) -> std::io::Result<Vec<(PathBuf, String)>> {
    let to = to.replace('\\', "\\\\").replace('"', "\\\"");
    let renamed = |line: &str| {
        let (fields, path) = line.split_once(" \"")?;
        let rest = after_name(path, from)?;
        rest.starts_with(['/', '"'])
            .then(|| format!("{fields} \"{to}{rest}"))
    };
    let mut changes = Vec::new();
    for side in ["path2", "path1"] {
        for ext in ["lst-old", "lst"] {
            let file = dir.join(format!("{session}.{side}.{ext}"));
            let text = match fs::read_to_string(&file) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let new: String = text
                .split_inclusive('\n')
                .map(|l| renamed(l).unwrap_or_else(|| l.to_string()))
                .collect();
            if new != text {
                changes.push((file, text, new));
            }
        }
    }
    let mut old = Vec::new();
    for (file, text, new) in changes {
        if let Err(e) = craft_atomic::atomic_write(&file, new.as_bytes()) {
            undo_rename(&old)?;
            return Err(e);
        }
        old.push((file, text));
    }
    Ok(old)
}

/// Writes the old text of the lists that `rename_folder` changed.
pub fn undo_rename(old: &[(PathBuf, String)]) -> std::io::Result<()> {
    for (file, text) in old {
        craft_atomic::atomic_write(file, text.as_bytes())?;
    }
    Ok(())
}

/// The rest of the Go-quoted text `quoted` after `name`, still quoted. Go
/// writes some characters as an escape, for example `\u00a0`. None when the
/// text does not start with `name`.
fn after_name<'a>(quoted: &'a str, name: &str) -> Option<&'a str> {
    let ends = quoted.char_indices().map(|(i, c)| i + c.len_utf8());
    std::iter::once(0)
        .chain(ends)
        .take_while(|end| *end <= name.len() * 10)
        .find(|end| unquote(&quoted[..*end]).as_deref() == Some(name))
        .map(|end| &quoted[end..])
}

/// The path of a line of a bisync file list, in the NFC form.
fn line_path(line: &str) -> Option<String> {
    if line.starts_with('#') {
        return None;
    }
    let (_, quoted) = line.split_once(" \"")?;
    Some(crate::settings::nfc(&unquote(quoted.strip_suffix('"')?)?))
}

/// The size and the modification time of a line of a bisync file list.
fn line_values(line: &str) -> Option<(u64, jiff::Timestamp)> {
    let (fields, _) = line.split_once(" \"")?;
    let fields: Vec<&str> = fields.split_whitespace().collect();
    let [flags, size, _hash, _id, time] = fields.as_slice() else {
        return None;
    };
    if *flags != "-" {
        return None;
    }
    // "2014-11-08T02:50:31.000000000+0000": jiff needs "+00:00".
    let (stamp, offset) = time.split_at_checked(time.len().checked_sub(5)?)?;
    let time = format!("{stamp}{}:{}", &offset[..3], &offset[3..]);
    Some((size.parse().ok()?, time.parse().ok()?))
}

/// A path for a comparison without the letter case, in the NFC form. For a
/// remote where `a.html` and `A.html` are the same file (Koofr).
pub fn fold(path: &str) -> String {
    crate::settings::nfc(path).to_lowercase()
}

/// The two file lists (path1, path2) that the next normal bisync of `session`
/// reads: the `.lst` files, or, when one is missing after a critical error,
/// their backups (`.lst-old`, `recover`).
pub fn prior(dir: &Path, session: &str) -> [PathBuf; 2] {
    let lists = |ext: &str| ["path1", "path2"].map(|p| dir.join(format!("{session}.{p}.{ext}")));
    let (lists, backups) = (lists("lst"), lists("lst-old"));
    if !lists.iter().all(|f| f.exists()) && backups.iter().all(|f| f.exists()) {
        backups
    } else {
        lists
    }
}

/// True when both file lists of `session` are usable (`prior`).
pub fn exist(dir: &Path, session: &str) -> bool {
    prior(dir, session).iter().all(|f| f.exists())
}

/// True when the two lists of `prior` exist and have no files. A normal
/// bisync refuses them ("empty prior Path1 listing").
pub fn empty(dir: &Path, session: &str) -> bool {
    prior(dir, session).iter().all(|file| {
        fs::read_to_string(file)
            .is_ok_and(|text| text.lines().all(|l| l.is_empty() || l.starts_with('#')))
    })
}

/// The lines of `paths` (NFC) in the lists of `prior`, for `add_lines`: a file
/// that waits for an answer leaves the lists and comes back (`Held`).
pub fn lines_of(dir: &Path, session: &str, paths: &HashSet<String>) -> [Vec<String>; 2] {
    last_lists(dir, session).map(|file| {
        let text = fs::read_to_string(file).unwrap_or_default();
        let lines = text
            .lines()
            .filter(|l| line_path(l).is_some_and(|p| paths.contains(&p)));
        lines.map(String::from).collect()
    })
}

/// Removes the lines of `paths` from the two bisync file lists of `session`.
/// `ignore_case` is for a remote that does not see the letter case (`fold`).
/// A file that leaves the sync through `_filter` then does not
/// count as a delete, so bisync does not stop at its limit (`--max-delete`).
/// Does nothing when the lists do not exist or have no such line.
///
/// The backups change too, before the lists (`remove_lines_where`).
///
/// After an error, do not start a bisync: a file with a line in the path2
/// list only counts as deleted online, and bisync then deletes or overwrites
/// the local file. So the path2 list changes first.
pub fn remove_lines(
    dir: &Path,
    session: &str,
    paths: &HashSet<String>,
    ignore_case: bool,
) -> std::io::Result<()> {
    let key = if ignore_case {
        fold
    } else {
        crate::settings::nfc
    };
    let paths: HashSet<String> = paths.iter().map(|p| key(p)).collect();
    remove_lines_where(dir, session, |p| paths.contains(&key(p)))
}

/// `remove_lines` for each path (NFC) for which `leaves` is true.
pub fn remove_lines_where(
    dir: &Path,
    session: &str,
    leaves: impl Fn(&str) -> bool,
) -> std::io::Result<()> {
    // After a failed or stopped sync, bisync reads the backups (`recover`):
    // a line that is only there would be a delete.
    for ext in ["lst-old", "lst"] {
        let file = |side: &str| dir.join(format!("{session}.{side}.{ext}"));
        for file in [file("path2"), file("path1")] {
            let text = match fs::read_to_string(&file) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                text => text?,
            };
            let kept: String = text
                .split_inclusive('\n')
                .filter(|line| {
                    // A slash at the end shows that the line is a folder.
                    let end = if line.starts_with('d') { "/" } else { "" };
                    line_path(line.trim_end()).is_none_or(|p| !leaves(&(p + end)))
                })
                .collect();
            if kept != text {
                craft_atomic::atomic_write(&file, kept.as_bytes())?;
            }
        }
    }
    Ok(())
}

/// After a critical error, only the backups can exist (`prior`). They become
/// the lists, as `recover` does, so that lines can go into them.
pub fn restore(dir: &Path, session: &str) -> std::io::Result<()> {
    let from = prior(dir, session);
    for (side, from) in ["path2", "path1"].iter().zip(from.iter().rev()) {
        let list = dir.join(format!("{session}.{side}.lst"));
        if *from != list && from.exists() {
            craft_atomic::atomic_write(&list, &fs::read(from)?)?;
        }
    }
    Ok(())
}

/// The lists of the last sync, also when bisync put them aside.
fn last_lists(dir: &Path, session: &str) -> [PathBuf; 2] {
    if aborted(dir, session) {
        return ["path1", "path2"].map(|s| dir.join(format!("{session}.{s}.lst-err")));
    }
    prior(dir, session)
}

/// The files of the last sync, as `entries` of each side. After a critical
/// error without backups, these are the lists that bisync put aside: they are
/// too old for a sync, but they tell which version changed.
pub fn last_entries(dir: &Path, session: &str) -> [HashMap<String, (u64, jiff::Timestamp)>; 2] {
    last_lists(dir, session).map(|list| entries(&list))
}

/// The name of a Go-quoted name (`strconv.Quote`) without its quotes. None
/// for a name that is not UTF-8, or for an escape that Go does not write.
fn unquote(quoted: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut rest = quoted;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if c == '"' {
            return None;
        }
        if c != '\\' {
            out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            continue;
        }
        let escape = rest.chars().next()?;
        rest = &rest[escape.len_utf8()..];
        let digits = match escape {
            'x' => 2,
            'u' => 4,
            'U' => 8,
            _ => {
                out.push(match escape {
                    '"' | '\\' => escape as u8,
                    'a' => 7,
                    'b' => 8,
                    't' => b'\t',
                    'n' => b'\n',
                    'v' => 11,
                    'f' => 12,
                    'r' => b'\r',
                    _ => return None,
                });
                continue;
            }
        };
        let (hex, after) = rest.split_at_checked(digits)?;
        rest = after;
        let value = u32::from_str_radix(hex, 16).ok()?;
        if escape == 'x' {
            // One byte, not one character.
            out.push(value as u8);
        } else {
            let c = char::from_u32(value)?;
            out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
    String::from_utf8(out).ok()
}

/// True if `file` is a file of the session `session`.
fn belongs_to(file: &str, session: &str) -> bool {
    file.strip_prefix(session)
        .is_some_and(|rest| rest.starts_with('.'))
}

/// Moves the files of the sessions `sessions` from the bisync folder `old` to
/// the bisync folder `new`. The files of other sessions (the user's own
/// rclone) stay. Then `old` and its parent are removed if they are empty.
/// Returns the number of moved files.
pub fn move_old_listings(old: &Path, new: &Path, sessions: &[String]) -> usize {
    let Ok(entries) = fs::read_dir(old) else {
        return 0;
    };
    let mut moved = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !sessions.iter().any(|s| belongs_to(name, s)) {
            continue;
        }
        let target = new.join(name);
        if target.exists() {
            continue;
        }
        // A rename fails across disks. Then copy and remove.
        let ok = fs::rename(entry.path(), &target).is_ok()
            || (fs::copy(entry.path(), &target).is_ok() && fs::remove_file(entry.path()).is_ok());
        if ok {
            moved += 1;
        }
    }
    // remove_dir removes only an empty folder.
    if fs::remove_dir(old).is_ok()
        && let Some(parent) = old.parent()
    {
        let _ = fs::remove_dir(parent);
    }
    moved
}

/// Removes the files of the session `session` from the bisync folder `dir`.
pub fn remove_listings(dir: &Path, session: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| belongs_to(name, session))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_leave_both_lists() {
        let dir = std::env::temp_dir().join("drivecraft-remove-lines-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| dir.join(format!("a.{name}"));
        let read = |name: &str| fs::read_to_string(file(name)).unwrap();
        let paths: HashSet<String> = ["Docs/Caf\u{e9}.html", "My\u{a0}page.html"]
            .map(String::from)
            .into();
        remove_lines(&dir, "a", &paths, true).unwrap();
        assert!(names(&dir).is_empty(), "no list, no new file");
        assert!(!empty(&dir, "a"), "a missing list is not an empty list");

        let line = |path: &str| listing_line(5, jiff::Timestamp::UNIX_EPOCH, path).unwrap();
        let header = "# bisync listing v1 from 2026-12-21T00:00:00.000000000+0000";
        let keep = line("Docs/a.txt");
        // The NFD form of the name, a different letter case, and an escape.
        let gone = line("Docs/cafe\u{301}.HTML");
        let escaped = line("X").replace('X', "My\\u00a0page.html");
        let full = format!("{header}\n{keep}\n{gone}\n{escaped}\n");
        let kept = format!("{header}\n{keep}\n");
        for side in ["path1.lst", "path2.lst"] {
            fs::write(file(side), &full).unwrap();
        }
        assert_eq!(entries(&file("path1.lst")).len(), 3);
        remove_lines(&dir, "a", &paths, true).unwrap();
        assert_eq!(
            (read("path1.lst"), read("path2.lst")),
            (kept.clone(), kept.clone())
        );
        assert!(!empty(&dir, "a"));

        // After a critical error, `recover` reads the backups.
        for side in ["path1", "path2"] {
            let list = file(&format!("{side}.lst"));
            fs::rename(&list, file(&format!("{side}.lst-err"))).unwrap();
            fs::write(file(&format!("{side}.lst-old")), &full).unwrap();
        }
        assert_eq!(
            prior(&dir, "a"),
            [file("path1.lst-old"), file("path2.lst-old")]
        );
        remove_lines(&dir, "a", &paths, true).unwrap();
        for side in ["path1", "path2"] {
            assert_eq!(read(&format!("{side}.lst-old")), kept, "the backups too");
            assert!(!file(&format!("{side}.lst")).exists());
        }
        restore(&dir, "a").unwrap();
        assert_eq!((read("path1.lst"), read("path2.lst")), (kept.clone(), kept));
        assert_eq!(prior(&dir, "a"), [file("path1.lst"), file("path2.lst")]);

        let other_case = ["docs/A.txt".to_string()].into();
        remove_lines(&dir, "a", &other_case, false).unwrap();
        assert!(
            !empty(&dir, "a"),
            "another file on a remote with letter case"
        );
        remove_lines(&dir, "a", &other_case, true).unwrap();
        assert!(empty(&dir, "a"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_path2_list_changes_first() {
        // A line in the path2 list only makes bisync delete the local file.
        let dir = std::env::temp_dir().join("drivecraft-remove-lines-error-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let line = listing_line(5, jiff::Timestamp::UNIX_EPOCH, "a.html").unwrap();
        fs::write(dir.join("a.path1.lst-old"), &line).unwrap();
        fs::write(dir.join("a.path2.lst-old"), &line).unwrap();
        // A folder at the place of the path2 list: the write fails.
        fs::create_dir_all(dir.join("a.path2.lst/x")).unwrap();
        assert!(remove_lines(&dir, "a", &["a.html".to_string()].into(), true).is_err());
        assert!(!dir.join("a.path1.lst").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn go_names_are_read() {
        let read = |s: &str| unquote(s);
        assert_eq!(
            read(r"a\tb\u00a0\U0001f600\x7f").as_deref(),
            Some("a\tb\u{a0}\u{1f600}\u{7f}")
        );
        assert_eq!(read("\\\"\\\\é").as_deref(), Some("\"\\é"));
        for wrong in [r"\xff", r"\u00", r"\q", "\\", "a\"b", r"\ud800", "\\u00é"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn listing_lines_match_the_format_of_rclone() {
        // Lines from a real MEGA list of rclone v1.76.0.
        let time: jiff::Timestamp = "2013-04-08T14:48:31Z".parse().unwrap();
        assert_eq!(
            listing_line(185038746, time, "HEAVENLY FORCE - COLLAPSE STUDIO.zip").unwrap(),
            r#"- 185038746 - - 2013-04-08T14:48:31.000000000+0000 "HEAVENLY FORCE - COLLAPSE STUDIO.zip""#
        );
        let time: jiff::Timestamp = "2014-07-31T21:40:50.5+02:00".parse().unwrap();
        assert_eq!(
            listing_line(23755, time, "dehumanrise-domination/rise/DRUM.mid").unwrap(),
            r#"-    23755 - - 2014-07-31T19:40:50.500000000+0000 "dehumanrise-domination/rise/DRUM.mid""#
        );
        assert_eq!(
            listing_line(1, time, r#"a "b" \ c.txt"#).unwrap(),
            r#"-        1 - - 2014-07-31T19:40:50.500000000+0000 "a \"b\" \\ c.txt""#
        );
        assert!(listing_line(1, time, "café/Ünïcode ✓.txt").is_some());
        assert_eq!(listing_line(1, time, "tab\there"), None);
        assert_eq!(listing_line(1, time, "nbsp\u{a0}here"), None);
        assert_eq!(listing_line(1, time, "zero\u{200b}width"), None);
        assert_eq!(listing_line(1, time, ""), None);
    }

    #[test]
    fn lines_are_added_once_and_only_to_a_list_that_exists() {
        let dir = std::env::temp_dir().join(format!("drivecraft-lines-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s.path1.lst");
        let time: jiff::Timestamp = "2014-11-08T02:50:31Z".parse().unwrap();
        let line = |p: &str| listing_line(10, time, p).unwrap();
        assert!(
            add_lines(&file, &[line("a.zip")]).is_err(),
            "no list, no file"
        );
        assert!(!file.exists());
        let header = "# bisync listing v1 from 2026-12-15T15:28:52.815944000+0000\n";
        fs::write(&file, format!("{header}{}\n", line("old.zip"))).unwrap();
        assert_eq!(
            add_lines(&file, &[line("old.zip"), line("a.zip")]).unwrap(),
            1
        );
        assert_eq!(add_lines(&file, &[line("a.zip")]).unwrap(), 0);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            format!("{header}{}\n{}\n", line("old.zip"), line("a.zip"))
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn entries_are_read_from_a_list() {
        let dir = std::env::temp_dir().join(format!("drivecraft-entry-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s.path2.lst");
        fs::write(
            &file,
            "# bisync listing v1 from 2026-12-15T15:28:52.815944000+0000\n\
             - 185038746 - - 2013-04-08T14:48:31.000000000+0000 \"HEAVENLY FORCE - COLLAPSE STUDIO.zip\"\n\
             -    23755 md5:abc - 2014-07-31T19:40:50.500000000+0000 \"rise/a \\\"b\\\".mid\"\n\
             -        5 - - 2014-07-31T19:40:50.000000000+0000 \"Cafe\u{301}.txt\"\n\
             -        1 - - 2014-07-31T19:40:50.000000000+0000 \"tab\\there\"\n",
        )
        .unwrap();
        let time = |s: &str| s.parse::<jiff::Timestamp>().unwrap();
        assert_eq!(
            entry(&file, "HEAVENLY FORCE - COLLAPSE STUDIO.zip"),
            Some((185038746, time("2013-04-08T14:48:31Z")))
        );
        assert_eq!(
            entry(&file, "rise/a \"b\".mid"),
            Some((23755, time("2014-07-31T19:40:50.5Z")))
        );
        assert_eq!(
            entry(&file, "Caf\u{e9}.txt").map(|e| e.0),
            Some(5),
            "NFD in the list"
        );
        assert_eq!(
            entry(&file, "tab\there").map(|e| e.0),
            Some(1),
            "a Go escape"
        );
        assert_eq!(entry(&file, "missing.zip"), None);
        assert_eq!(entry(&dir.join("none.lst"), "a"), None);
        // A line that DriveCraft writes, it reads back.
        let line = listing_line(7, time("2020-01-02T03:04:05.123456789Z"), "x/y z.txt").unwrap();
        fs::write(&file, format!("{line}\n")).unwrap();
        assert_eq!(
            entry(&file, "x/y z.txt"),
            Some((7, time("2020-01-02T03:04:05.123456789Z")))
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn aborted_lists_are_found() {
        let dir = std::env::temp_dir().join(format!("dc-aborted-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let touch = |name: &str| fs::write(dir.join(format!("s.{name}")), "").unwrap();
        let clear = || {
            for e in fs::read_dir(&dir).unwrap() {
                fs::remove_file(e.unwrap().path()).unwrap();
            }
        };
        // Normal lists.
        touch("path1.lst");
        touch("path2.lst");
        assert!(!aborted(&dir, "s"));
        // A critical error after the first sync: no backups.
        clear();
        touch("path1.lst-err");
        touch("path2.lst-err");
        assert!(aborted(&dir, "s"));
        assert!(!aborted(&dir, "other"));
        // With backups, `recover` uses them.
        touch("path1.lst-old");
        touch("path2.lst-old");
        assert!(!aborted(&dir, "s"));
        // A lock file: a job can still run.
        assert!(!locked(&dir, "s"));
        fs::write(dir.join("s.lck"), "").unwrap();
        assert!(locked(&dir, "s"));
        assert!(!locked(&dir, "other"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_session_name_is_the_one_of_rclone() {
        // Names from the bisync folder of rclone v1.76.0.
        assert_eq!(
            session_name(Path::new("/Users/fab/DriveCraft/OneDrive"), "onedrive:"),
            "Users_fab_DriveCraft_OneDrive..onedrive_"
        );
        assert_eq!(
            session_name(
                Path::new("/Users/fab/DriveCraft/iCloud Drive"),
                "iclouddrive:"
            ),
            "Users_fab_DriveCraft_iCloud_Drive..iclouddrive_"
        );
        // rclone gives the local root of Windows as \\?\C:\..., and removes
        // the prefix.
        assert_eq!(
            session_name(Path::new(r"C:\Users\me\DriveCraft\OneDrive"), "onedrive-2:"),
            "C__Users_me_DriveCraft_OneDrive..onedrive-2_"
        );
        assert_eq!(
            session_name(
                Path::new(r"\\?\C:\Users\me\DriveCraft\OneDrive"),
                "onedrive-2:"
            ),
            "C__Users_me_DriveCraft_OneDrive..onedrive-2_"
        );
        // rclone gives a network folder as \\?\UNC\nas\home\..., and removes
        // only \\?\.
        assert_eq!(
            session_name(Path::new(r"\\nas\home\DriveCraft\OneDrive"), "onedrive:"),
            "UNC_nas_home_DriveCraft_OneDrive..onedrive_"
        );
        // Names from the bundled rclone v1.76.0: it removes the first {...}.
        assert_eq!(
            session_name(Path::new("/Users/me/DriveCraft/a{x}b}c"), "mega:"),
            "Users_me_DriveCraft_ab}c..mega_"
        );
        assert_eq!(
            session_name(Path::new("/Users/me/DriveCraft/two{1}m{2}n"), "mega:"),
            "Users_me_DriveCraft_twom{2}n..mega_"
        );
        assert_eq!(
            session_name(Path::new("/Users/me/DriveCraft/a}b{c}d"), "mega:"),
            "Users_me_DriveCraft_a}b{c}d..mega_"
        );
        // An S3 account syncs a bucket or a folder in it (rclone v1.76.0).
        assert_eq!(
            session_name(Path::new("/Users/me/DriveCraft/S3"), "s3:dc-bucket/sub"),
            "Users_me_DriveCraft_S3..s3_dc-bucket_sub"
        );
    }

    fn touch(dir: &Path, names: &[&str]) {
        for name in names {
            fs::write(dir.join(name), name).unwrap();
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn only_the_files_of_drivecraft_move() {
        let base = std::env::temp_dir().join("drivecraft-listings-move");
        let _ = fs::remove_dir_all(&base);
        let old = base.join("rclone/bisync");
        let new = base.join("drivecraft/rclone/bisync");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();
        let ours = "Users_me_DriveCraft_OneDrive..onedrive_";
        touch(
            &old,
            &[
                &format!("{ours}.path1.lst"),
                &format!("{ours}.path2.lst-old"),
                &format!("{ours}.lck"),
                // A different remote with the same start.
                "Users_me_DriveCraft_OneDrive..onedrive_2_.path1.lst",
                // The user's own rclone.
                "Users_me_Documents..mydrive_.path1.lst",
            ],
        );
        let moved = move_old_listings(&old, &new, &[ours.to_string()]);
        assert_eq!(moved, 3);
        assert_eq!(
            names(&new),
            vec![
                format!("{ours}.lck"),
                format!("{ours}.path1.lst"),
                format!("{ours}.path2.lst-old"),
            ]
        );
        assert_eq!(
            names(&old),
            vec![
                "Users_me_Documents..mydrive_.path1.lst",
                "Users_me_DriveCraft_OneDrive..onedrive_2_.path1.lst",
            ]
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_empty_old_folder_is_removed() {
        let base = std::env::temp_dir().join("drivecraft-listings-empty");
        let _ = fs::remove_dir_all(&base);
        let old = base.join("rclone/bisync");
        let new = base.join("new");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();
        let ours = "home_me_DriveCraft_Dropbox..dropbox_";
        touch(&old, &[&format!("{ours}.path1.lst")]);
        assert_eq!(move_old_listings(&old, &new, &[ours.to_string()]), 1);
        assert!(!base.join("rclone").exists());
        // A file in the new folder is newer: it stays, the old one too.
        fs::create_dir_all(&old).unwrap();
        touch(&old, &[&format!("{ours}.path1.lst")]);
        assert_eq!(move_old_listings(&old, &new, &[ours.to_string()]), 0);
        assert!(old.join(format!("{ours}.path1.lst")).exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_sign_out_removes_only_its_files() {
        let dir = std::env::temp_dir().join("drivecraft-listings-remove");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ours = "home_me_DriveCraft_MEGA..mega_";
        touch(
            &dir,
            &[
                &format!("{ours}.path1.lst"),
                &format!("{ours}.path2.lst"),
                "home_me_DriveCraft_MEGA..mega_2_.path1.lst",
            ],
        );
        remove_listings(&dir, ours);
        assert_eq!(
            names(&dir),
            vec!["home_me_DriveCraft_MEGA..mega_2_.path1.lst"]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_new_line_does_not_replace_an_entry() {
        let line = |path: &str, size: u64| {
            format!("- {size:>8} - - 2026-01-01T00:00:00.000000000+0000 \"{path}\"")
        };
        let lines = [line("a.txt", 2), line("b.txt", 3)];
        let entries = with_lines(entries_of(&line("a.txt", 1)), lines.iter());
        assert_eq!((entries["a.txt"].0, entries["b.txt"].0), (1, 3));
        // The same as in the list.
        let name = format!("drivecraft-new-line-{}", std::process::id());
        let file = std::env::temp_dir().join(name);
        fs::write(&file, line("a.txt", 1) + "\n").unwrap();
        add_lines(&file, &lines).unwrap();
        assert_eq!(super::entries(&file), entries);
        fs::remove_file(&file).unwrap();
    }

    #[test]
    fn a_folder_gets_another_name_in_the_lists() {
        let dir =
            std::env::temp_dir().join(format!("drivecraft-times-{}-name", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let line = |path: &str| format!("-        1 - - 2026-01-01T00:00:00.0+0000 \"{path}\"\n");
        let text = |cafe: &str| {
            ["", "/a.txt", "/Sub/b.txt", "s/c.txt", ".txt"]
                .map(|rest| {
                    let own = matches!(rest, "" | "/a.txt" | "/Sub/b.txt");
                    let name = if own { cafe } else { "Cafe\u{301}" };
                    line(&format!("Docs/{name}{rest}"))
                })
                .concat()
                + &line("Cafe\u{301}/d.txt")
        };
        for file in ["s.path1.lst", "s.path2.lst", "s.path2.lst-old"] {
            fs::write(dir.join(file), text("Cafe\u{301}")).unwrap();
        }
        let old = rename_folder(&dir, "s", "Docs/Cafe\u{301}", "Docs/Caf\u{e9}").unwrap();
        for file in ["s.path1.lst", "s.path2.lst", "s.path2.lst-old"] {
            let now = fs::read_to_string(dir.join(file)).unwrap();
            assert_eq!(now, text("Caf\u{e9}"), "{file}");
        }
        assert!(!dir.join("s.path1.lst-old").exists());
        // The rename on the disk failed.
        undo_rename(&old).unwrap();
        for file in ["s.path1.lst", "s.path2.lst", "s.path2.lst-old"] {
            let now = fs::read_to_string(dir.join(file)).unwrap();
            assert_eq!(now, text("Cafe\u{301}"), "{file}");
        }
        // Go writes a no-break space as an escape.
        let list = dir.join("s.path1.lst");
        fs::write(&list, line("Cafe\u{301}\\u00a0x/a\\u00a0b.txt")).unwrap();
        rename_folder(&dir, "s", "Cafe\u{301}\u{a0}x", "Caf\u{e9}\u{a0}x").unwrap();
        let now = fs::read_to_string(&list).unwrap();
        assert_eq!(now, line("Caf\u{e9}\u{a0}x/a\\u00a0b.txt"));
        // A list that DriveCraft cannot read: no list changes.
        fs::write(&list, line("Cafe\u{301}/a.txt")).unwrap();
        fs::write(dir.join("s.path2.lst"), line("Cafe\u{301}/a.txt")).unwrap();
        fs::remove_file(&list).unwrap();
        fs::create_dir(&list).unwrap();
        assert!(rename_folder(&dir, "s", "Cafe\u{301}", "Caf\u{e9}").is_err());
        let now = fs::read_to_string(dir.join("s.path2.lst")).unwrap();
        assert_eq!(now, line("Cafe\u{301}/a.txt"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_list_gets_the_time_of_an_earlier_version() {
        let dir = std::env::temp_dir().join(format!("drivecraft-times-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let time = |s: &str| s.parse::<jiff::Timestamp>().unwrap();
        let (old, new) = (time("2026-01-01T10:00:00Z"), time("2026-01-01T10:00:05.5Z"));
        let line = |size, t, name: &str| listing_line(size, t, name).unwrap();
        let text = |a: String, b: String| format!("# head\n{a}\n{b}\n");
        let list = dir.join("s.path1.lst");
        fs::write(&list, text(line(3, new, "a.txt"), line(9, new, "b.txt"))).unwrap();
        let versions = [("a.txt", 3), ("b.txt", 4)].map(|(p, size)| (p.to_string(), (size, old)));
        set_times(&dir, "s", &versions.into()).unwrap();
        // The size of `b.txt` is new, so the resync copied it.
        let expected = text(line(3, old, "a.txt"), line(9, new, "b.txt"));
        assert_eq!(fs::read_to_string(&list).unwrap(), expected);
        fs::remove_dir_all(&dir).unwrap();
    }
}
