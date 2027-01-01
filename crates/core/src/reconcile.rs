//! The sync decision for one file.
//!
//! `decide` compares the file on this computer and the file online with
//! their versions after the last sync, and gives one action. It has no access
//! to the disk, to rclone, or to the settings, so the unit tests check the
//! full table. It never guesses: when it cannot know which version is right,
//! both versions stay.
//!
//! The caller:
//! - reads the local file after the online request, not before it: a file can
//!   change while the request runs;
//! - finds a file by the NFC form of its path, but uses the name on the disk
//!   and the name of the provider for each operation;
//! - checks the version again just before an action that overwrites or deletes.

use std::collections::BTreeMap;

use jiff::Timestamp;

use crate::ondemand::{FileChanges, SideChange};

/// The size and the modification time of a file.
pub type SizeTime = (u64, Timestamp);

/// What the provider can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Abilities {
    /// This computer has priority, because the provider has no usable
    /// modification times and no hashes (`Provider::computer_wins`, only
    /// MEGA). The online time then says nothing.
    pub computer_wins: bool,
}

/// What is on this computer now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Here {
    Missing,
    Placeholder,
    File(SizeTime),
    /// A link, a folder, or an entry that DriveCraft cannot read.
    Unknown,
}

/// What was on this computer after the last sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LastHere {
    Placeholder,
    File(SizeTime),
}

/// The state after the last sync. None: DriveCraft does not know it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Last {
    pub here: Option<LastHere>,
    pub online: Option<SizeTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Here,
    Online,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Both sides are as after the last sync.
    Nothing,
    /// The two sides fit together. Only the last versions change.
    Record,
    /// The file is on no side any more: its last versions go.
    Forget,
    Upload,
    Download,
    /// The user deleted it here, and it did not change online. The plan of
    /// the full sync decides if DriveCraft asks first.
    DeleteOnline,
    /// It was deleted online, and it did not change here.
    DeleteHere,
    MakePlaceholder,
    RemovePlaceholder,
    /// Two versions that perhaps have the same content. Same content:
    /// `Record`. Different content, or no way to compare it: both stay, and
    /// `keeps_name` has the original name.
    CompareContent {
        keeps_name: Side,
    },
    /// Two different versions. `keeps_name` has the original name, and the
    /// other one gets a conflict name.
    KeepBoth {
        keeps_name: Side,
    },
    /// DriveCraft cannot know what to do, so it changes nothing.
    Stop(Reason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The entry on this computer is a link, a folder, or not readable.
    UnknownHere,
}

/// This computer, against the last sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HereState {
    /// Nothing is here, and DriveCraft knows no earlier file.
    Never,
    /// The user deleted the placeholder or the file.
    Deleted,
    Placeholder,
    Same,
    Changed,
    /// A file without a last version.
    New,
    /// A real file in place of a placeholder, for example from a program
    /// that saved it. It has nothing to do with the file online.
    InPlaceOfPlaceholder,
    Unknown,
}

/// The online side, against the last sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OnlineState {
    Never,
    Deleted,
    Same,
    Changed,
    /// A file without a last version.
    New,
}

/// True when two times differ by at most one second, the largest precision of
/// the providers that keep modification times.
fn same_second(a: Timestamp, b: Timestamp) -> bool {
    a.as_nanosecond().abs_diff(b.as_nanosecond()) <= 1_000_000_000
}

/// True when a local file changed since its last version. A later time is
/// always a change. An earlier time in the same second is not: some disks
/// (exFAT) cut the time down.
pub fn changed_here(now: SizeTime, last: SizeTime) -> bool {
    now.0 != last.0 || now.1 > last.1 || !same_second(now.1, last.1)
}

/// True when an online file is not the one of the last sync. An exact
/// comparison of the times gives false changes: after an upload, the last
/// version can have the fraction of the local time, and the server has whole
/// seconds.
pub fn changed_online(now: SizeTime, last: SizeTime, provider: Abilities) -> bool {
    now.0 != last.0 || !(provider.computer_wins || same_second(now.1, last.1))
}

/// The same size and time on both sides.
pub fn same_size_and_time(a: SizeTime, b: SizeTime) -> bool {
    a.0 == b.0 && same_second(a.1, b.1)
}

/// True when the file here and the file online (`now`) are the ones in the
/// lists of the last sync (`last`). Then the local copy can go, so the local
/// comparison is strict: a file that changed a moment later stays. rclone gives
/// the online time rounded to the precision of the provider (SMB: 1
/// millisecond), but the list has all digits. Without times, bisync writes the
/// local time after an upload.
pub fn same_as_listed(
    now: (SizeTime, SizeTime),
    last: (SizeTime, SizeTime),
    provider: Abilities,
) -> bool {
    let same = |a: SizeTime, b: SizeTime, limit: u128| {
        a.0 == b.0 && a.1.as_nanosecond().abs_diff(b.1.as_nanosecond()) <= limit
    };
    let online_limit = match provider.computer_wins {
        true => u128::MAX,
        false => 1_000_000,
    };
    same(now.0, last.0, 1_000) && same(now.1, last.1, online_limit)
}

/// True when `a` is newer than `b` for a provider with a precision of up to
/// one second.
fn newer(a: SizeTime, b: SizeTime) -> bool {
    a.1 > b.1 && !same_second(a.1, b.1)
}

fn here_state(here: Here, last: Option<LastHere>) -> HereState {
    match (here, last) {
        (Here::Missing, None) => HereState::Never,
        (Here::Missing, Some(_)) => HereState::Deleted,
        (Here::Placeholder, _) => HereState::Placeholder,
        (Here::File(_), None) => HereState::New,
        (Here::File(_), Some(LastHere::Placeholder)) => HereState::InPlaceOfPlaceholder,
        (Here::File(now), Some(LastHere::File(last))) => {
            if changed_here(now, last) {
                HereState::Changed
            } else {
                HereState::Same
            }
        }
        (Here::Unknown, _) => HereState::Unknown,
    }
}

fn online_state(
    online: Option<SizeTime>,
    last: Option<SizeTime>,
    provider: Abilities,
) -> OnlineState {
    match (online, last) {
        (None, None) => OnlineState::Never,
        (None, Some(_)) => OnlineState::Deleted,
        (Some(_), None) => OnlineState::New,
        (Some(now), Some(last)) => {
            if changed_online(now, last, provider) {
                OnlineState::Changed
            } else {
                OnlineState::Same
            }
        }
    }
}

/// The action for one file. `online` is None when a complete listing does not
/// have the file: after a failed listing, do not call this.
pub fn decide(here: Here, online: Option<SizeTime>, last: Last, provider: Abilities) -> Action {
    use HereState as H;
    use OnlineState as O;
    let state = (
        here_state(here, last.here),
        online_state(online, last.online, provider),
    );
    // No general last arm: a new state must not compile until someone
    // decides about it.
    match state {
        (H::Never | H::Deleted, O::Never | O::Deleted) => Action::Forget,
        (H::Never, O::Same | O::Changed | O::New) => Action::MakePlaceholder,
        (H::Deleted, O::Same) => Action::DeleteOnline,
        // The user did not see this version, so it stays online.
        (H::Deleted, O::Changed | O::New) => Action::MakePlaceholder,

        (H::Placeholder, O::Never | O::Deleted) => Action::RemovePlaceholder,
        (H::Placeholder, O::Same) => match last.here {
            Some(LastHere::Placeholder) => Action::Nothing,
            Some(LastHere::File(_)) | None => Action::Record,
        },
        (H::Placeholder, O::Changed | O::New) => Action::Record,

        (H::Same, O::Same) => Action::Nothing,
        (H::Same, O::Changed) => Action::Download,
        (H::Same, O::Deleted) => Action::DeleteHere,
        // Without a last version online, nobody deleted it there.
        (H::Same, O::Never) => Action::Upload,

        (H::Changed | H::New | H::InPlaceOfPlaceholder, O::Never | O::Deleted) => Action::Upload,
        (H::Changed, O::Same) => Action::Upload,
        // The local file comes from the online version, for example a
        // download whose local version was not recorded.
        (H::New, O::Same) => match same_file(here, online, provider) {
            true => Action::Record,
            false => Action::Upload,
        },
        // Both changed to the same size and time: only the content tells.
        (H::Changed, O::Changed) => two_versions(here, online, provider),
        (H::Same | H::Changed | H::New, O::New) | (H::New, O::Changed) => {
            match same_file(here, online, provider) {
                true => Action::Record,
                false => two_versions(here, online, provider),
            }
        }
        (H::InPlaceOfPlaceholder, O::Same | O::Changed | O::New) => {
            two_versions(here, online, provider)
        }

        (H::Unknown, O::Never | O::Deleted | O::Same | O::Changed | O::New) => {
            Action::Stop(Reason::UnknownHere)
        }
    }
}

/// True when the two sides have the same size and time. Without usable times,
/// nobody knows.
fn same_file(here: Here, online: Option<SizeTime>, provider: Abilities) -> bool {
    match (here, online) {
        (Here::File(here), Some(online)) => {
            !provider.computer_wins && here.0 == online.0 && same_second(here.1, online.1)
        }
        _ => false,
    }
}

/// Two versions that exist now, and that are not from one last version.
fn two_versions(here: Here, online: Option<SizeTime>, provider: Abilities) -> Action {
    let (Here::File(here), Some(online)) = (here, online) else {
        return Action::Stop(Reason::UnknownHere);
    };
    let keeps_name = if provider.computer_wins || !newer(online, here) {
        Side::Here
    } else {
        Side::Online
    };
    if here.0 == online.0 {
        Action::CompareContent { keeps_name }
    } else {
        Action::KeepBoth { keeps_name }
    }
}

/// What a file that is on both sides needs before a resync of bisync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeforeResync {
    /// The resync does the correct thing.
    Nothing,
    /// The local file needs a conflict name: the resync would overwrite a
    /// version that is only on one side.
    KeepBoth,
    /// The same, but only when the content is different.
    CompareContent,
    /// A resync is not safe.
    Stop,
}

/// A resync does not know the last sync: the newer version wins
/// (`resyncMode: newer`), or with `computer_wins` the local version. So the
/// action of `decide` is safe only when it is what the resync does.
pub fn before_resync(
    here: SizeTime,
    online: SizeTime,
    last: Last,
    provider: Abilities,
) -> BeforeResync {
    let wins_here = provider.computer_wins || newer(here, online);
    let wins_online = !provider.computer_wins && newer(online, here);
    let unless = |safe: bool| match (safe, provider.computer_wins) {
        (true, _) => BeforeResync::Nothing,
        (false, false) => BeforeResync::KeepBoth,
        // The old local version would win, and no conflict name helps: the
        // resync of such a provider compares only the size.
        (false, true) => BeforeResync::Stop,
    };
    match decide(Here::File(here), Some(online), last, provider) {
        Action::Nothing | Action::Record => BeforeResync::Nothing,
        Action::Upload => unless(wins_here),
        Action::Download => unless(wins_online),
        Action::CompareContent { .. } if !provider.computer_wins => BeforeResync::CompareContent,
        Action::CompareContent { .. } | Action::KeepBoth { .. } => unless(false),
        Action::Forget
        | Action::DeleteOnline
        | Action::DeleteHere
        | Action::MakePlaceholder
        | Action::RemovePlaceholder
        | Action::Stop(_) => BeforeResync::Stop,
    }
}

/// A file of the last sync, here and online (in this order).
#[derive(Clone, Copy, Debug)]
pub struct FileNow<'a> {
    pub path: &'a str,
    pub last: [Option<SizeTime>; 2],
    pub now: [Option<SizeTime>; 2],
}

/// More than `limit` changes, and more than half of the files: a program can
/// have damaged them, so the user must answer first.
pub fn many_changes(changes: usize, files: usize, limit: usize) -> bool {
    changes > limit && changes * 2 > files
}

/// Gives the changes that the user must approve before a sync, or nothing
/// when it can run, also with the `force` of bisync. The user must answer when
/// one side has more than `limit` files without an answer, and more than half
/// of them are missing, or none is the same (the limits of bisync itself), or
/// there are `many_changes`. An answer (`approved`) counts only for the same
/// change.
pub fn to_approve<'a>(
    files: impl IntoIterator<Item = FileNow<'a>>,
    approved: &BTreeMap<String, FileChanges>,
    provider: Abilities,
    limit: usize,
) -> BTreeMap<String, FileChanges> {
    let mut changes = BTreeMap::new();
    // The files without an answer on each side: all, missing, and the same.
    let mut counts = [[0usize; 3]; 2];
    for FileNow { path, last, now } in files {
        let side = |i: usize, changed: fn(SizeTime, SizeTime, Abilities) -> bool| {
            // Without a last version, there is no change to lose.
            let Some(last) = last[i] else {
                return SideChange::Same;
            };
            SideChange::of(now[i].map(|now| !changed(now, last, provider)))
        };
        let change = (
            side(0, |now, last, _| changed_here(now, last)),
            side(1, changed_online),
        );
        if change != (SideChange::Same, SideChange::Same) {
            // The sync has nothing to do: gone on both sides, or the same
            // new version on both sides.
            let done = match now {
                [None, None] => true,
                [Some(here), Some(online)] => same_size_and_time(here, online),
                _ => false,
            };
            if done {
                continue;
            }
            changes.insert(path.to_string(), change);
            if approved.get(path) == Some(&change) {
                continue;
            }
        }
        for (i, change) in [change.0, change.1].into_iter().enumerate() {
            if last[i].is_some() {
                counts[i][0] += 1;
                counts[i][1] += usize::from(change == SideChange::Gone);
                counts[i][2] += usize::from(change == SideChange::Same);
            }
        }
    }
    let few = counts.iter().all(|[all, ..]| *all <= limit);
    let fine = |[all, gone, same]: &[usize; 3]| {
        gone * 2 <= *all && *same > 0 && !many_changes(all - same, *all, limit)
    };
    if few || counts.iter().all(fine) {
        changes.clear();
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMES: Abilities = Abilities {
        computer_wins: false,
    };
    const MEGA: Abilities = Abilities {
        computer_wins: true,
    };

    fn v(size: u64, second: i64) -> SizeTime {
        (size, Timestamp::from_second(second).unwrap())
    }

    fn ms(size: u64, millisecond: i64) -> SizeTime {
        (size, Timestamp::from_millisecond(millisecond).unwrap())
    }

    /// 30 files of the last sync; `now` gives the two sides of each one.
    fn asks(
        now: impl Fn(usize) -> [Option<SizeTime>; 2],
        approved: &BTreeMap<String, FileChanges>,
    ) -> BTreeMap<String, FileChanges> {
        let paths: Vec<String> = (0..30).map(|i| format!("{i:02}")).collect();
        let files = paths.iter().enumerate().map(|(i, path)| FileNow {
            path,
            last: [Some(v(3, 100)); 2],
            now: now(i),
        });
        to_approve(files, approved, TIMES, 20)
    }

    #[test]
    fn many_changes_need_an_answer() {
        use SideChange::{Changed, Gone, Same};
        let (old, new) = (Some(v(3, 100)), Some(v(4, 200)));
        let none = BTreeMap::new();
        // The limits of bisync: more than half are gone, or none is the same.
        let gone = |n: usize| move |i: usize| [old.filter(|_| i >= n), old];
        assert!(asks(gone(15), &none).is_empty());
        let asked = asks(gone(16), &none);
        assert_eq!(asked.len(), 16);
        assert!(asked.values().all(|c| *c == (Gone, Same)));
        // Edits: more than 20 files, and more than half.
        let edited = |n: usize| move |i: usize| [if i < n { new } else { old }, old];
        assert!(asks(edited(20), &none).is_empty());
        assert_eq!(asks(edited(21), &none).len(), 21);
        let edits = asks(|_| [old, new], &none);
        assert_eq!(edits.len(), 30);
        assert!(edits.values().all(|c| *c == (Same, Changed)));

        // An answer counts only for the same change of the same file.
        assert!(asks(gone(16), &asked).is_empty());
        assert_eq!(asks(gone(30), &asked).len(), 0, "14 files are few files");
        assert_eq!(asks(|_| [None, old], &edits).len(), 30);
        assert_eq!(asks(|_| [new, old], &edits).len(), 30);

        // Nothing can get lost: gone on both sides, or the same on both.
        assert!(asks(|_| [None, None], &none).is_empty());
        assert!(asks(|_| [new, new], &none).is_empty());
    }

    /// The time of an SMB file has 100 nanoseconds in the list, and whole
    /// milliseconds in the answer of rclone. An edit here a half millisecond
    /// after the listed time is not the file of the last sync.
    #[test]
    fn a_local_copy_goes_only_when_it_is_the_listed_file() {
        let ns = |size: u64, ns: i128| (size, Timestamp::from_nanosecond(ns).unwrap());
        let listed = ns(3, 5_564_487_000);
        let rounded = ns(3, 5_564_000_000);
        let same =
            |here, online, provider| same_as_listed((here, online), (listed, listed), provider);
        assert!(same(listed, rounded, TIMES));
        for here in [
            ns(3, 5_564_987_000),
            ns(3, 5_563_987_000),
            ns(4, 5_564_487_000),
        ] {
            assert!(!same(here, rounded, TIMES), "{here:?}");
            assert!(!same(here, rounded, MEGA), "{here:?}");
        }
        assert!(!same(listed, ns(3, 5_566_000_000), TIMES));
        assert!(!same(listed, ns(4, 5_564_000_000), TIMES));
        // No times online: only the size counts there.
        assert!(same(listed, ns(3, 99_000_000_000), MEGA));
        assert!(!same(listed, ns(4, 5_564_000_000), MEGA));
    }

    const KEEP_HERE: Action = Action::KeepBoth {
        keeps_name: Side::Here,
    };
    const KEEP_ONLINE: Action = Action::KeepBoth {
        keeps_name: Side::Online,
    };

    /// Each state here (rows) with each state online (columns). The last
    /// version is `(4, 100)` on both sides. The changed version here is of
    /// second 200, the one online of second 300.
    #[test]
    fn the_full_table() {
        use Action::*;
        let last = v(4, 100);
        let (edited, online_edit) = (v(9, 200), v(8, 300));
        let file = Some(LastHere::File(last));
        let placeholder = Some(LastHere::Placeholder);
        let stop = Stop(Reason::UnknownHere);
        // The online file and its last version.
        let columns = [
            (None, None),                    // never
            (None, Some(last)),              // deleted
            (Some(last), Some(last)),        // same
            (Some(online_edit), Some(last)), // changed
            (Some(online_edit), None),       // new
        ];
        let mp = MakePlaceholder;
        let rp = RemovePlaceholder;
        #[rustfmt::skip]
        let table = [
            (Here::Missing, None,           [Forget, Forget, mp, mp, mp]),
            (Here::Missing, file,           [Forget, Forget, DeleteOnline, mp, mp]),
            (Here::Missing, placeholder,    [Forget, Forget, DeleteOnline, mp, mp]),
            (Here::Placeholder, placeholder,[rp, rp, Nothing, Record, Record]),
            (Here::Placeholder, file,       [rp, rp, Record, Record, Record]),
            (Here::Placeholder, None,       [rp, rp, Record, Record, Record]),
            (Here::File(last), file,        [Upload, DeleteHere, Nothing, Download, KEEP_ONLINE]),
            (Here::File(edited), file,      [Upload, Upload, Upload, KEEP_ONLINE, KEEP_ONLINE]),
            (Here::File(edited), None,      [Upload, Upload, Upload, KEEP_ONLINE, KEEP_ONLINE]),
            (Here::File(edited), placeholder,[Upload, Upload, KEEP_HERE, KEEP_ONLINE, KEEP_ONLINE]),
            (Here::Unknown, file,           [stop; 5]),
            (Here::Unknown, placeholder,    [stop; 5]),
            (Here::Unknown, None,           [stop; 5]),
        ];
        for (here, last_here, wanted) in table {
            for ((online, last_online), wanted) in columns.into_iter().zip(wanted) {
                let last = Last {
                    here: last_here,
                    online: last_online,
                };
                let context = format!("{here:?}, last {last:?}, online {online:?}");
                assert_eq!(decide(here, online, last, TIMES), wanted, "{context}");
                // MEGA: the same, but this computer keeps the name.
                let mega = match wanted {
                    KeepBoth { .. } => KEEP_HERE,
                    other => other,
                };
                assert_eq!(decide(here, online, last, MEGA), mega, "MEGA: {context}");
            }
        }
    }

    /// No action deletes or overwrites a version that is only on one side.
    #[test]
    fn no_action_loses_a_version() {
        let versions = [v(4, 100), v(4, 200), v(4, 300), v(9, 50), v(9, 300)];
        let mut here: Vec<Here> = versions.iter().map(|v| Here::File(*v)).collect();
        here.extend([Here::Missing, Here::Placeholder, Here::Unknown]);
        let mut last_here: Vec<_> = versions.iter().map(|v| Some(LastHere::File(*v))).collect();
        last_here.extend([None, Some(LastHere::Placeholder)]);
        let mut maybe: Vec<Option<SizeTime>> = versions.iter().copied().map(Some).collect();
        maybe.push(None);
        for provider in [TIMES, MEGA] {
            for &h in &here {
                for &o in &maybe {
                    for &lh in &last_here {
                        for &lo in &maybe {
                            let last = Last {
                                here: lh,
                                online: lo,
                            };
                            let action = decide(h, o, last, provider);
                            let context = format!("{h:?} {o:?} {last:?} {provider:?}: {action:?}");
                            // The online version goes: it must be the known one.
                            if matches!(action, Action::Upload | Action::DeleteOnline)
                                && let Some(now) = o
                            {
                                let known = lo.expect(&context);
                                assert!(!changed_online(now, known, provider), "{context}");
                            }
                            // The local version goes: it must be the known one.
                            if matches!(action, Action::Download | Action::DeleteHere) {
                                let (Here::File(now), Some(LastHere::File(known))) = (h, lh) else {
                                    panic!("{context}");
                                };
                                assert!(!changed_here(now, known), "{context}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_time_of_a_local_file() {
        let last = ms(4, 100_500);
        assert!(!changed_here(ms(4, 100_500), last));
        assert!(changed_here(ms(4, 100_501), last), "later in the second");
        assert!(!changed_here(ms(4, 100_000), last), "exFAT cuts it down");
        assert!(changed_here(ms(4, 99_000), last), "an older file");
        assert!(changed_here(ms(5, 100_500), last), "another size");
    }

    #[test]
    fn the_time_of_an_online_file() {
        let last = ms(4, 100_500);
        assert!(!changed_online(v(4, 100), last, TIMES), "whole seconds");
        assert!(changed_online(v(4, 102), last, TIMES));
        assert!(changed_online(v(5, 100), last, TIMES));
        // MEGA: only the size shows a change.
        assert!(!changed_online(v(4, 900), last, MEGA));
        assert!(changed_online(v(5, 100), last, MEGA));
    }

    /// The same size: only the content tells if two versions are the same.
    #[test]
    fn two_versions_with_the_same_size() {
        let last = Last {
            here: Some(LastHere::File(v(4, 100))),
            online: Some(v(4, 100)),
        };
        let compare = |keeps_name| Action::CompareContent { keeps_name };
        let both = |here, online| decide(Here::File(here), Some(online), last, TIMES);
        assert_eq!(both(v(9, 200), v(9, 200)), compare(Side::Here));
        assert_eq!(both(v(9, 200), v(9, 300)), compare(Side::Online));
        // New on both sides with the same time: a download, or a copy by a
        // different program that keeps the time.
        let new = |online, provider| {
            decide(
                Here::File(v(9, 200)),
                Some(online),
                Last::default(),
                provider,
            )
        };
        assert_eq!(new(v(9, 200), TIMES), Action::Record);
        assert_eq!(new(v(9, 300), TIMES), compare(Side::Online));
        assert_eq!(new(v(9, 200), MEGA), compare(Side::Here), "no times");
    }

    #[test]
    fn a_resync_loses_no_version() {
        use BeforeResync::{CompareContent, KeepBoth, Nothing, Stop};
        let first = v(4, 100);
        let last = Last {
            here: Some(LastHere::File(first)),
            online: Some(first),
        };
        let check = |here, online| before_resync(here, online, last, TIMES);
        assert_eq!(check(v(9, 200), first), Nothing, "a local change uploads");
        assert_eq!(check(first, v(9, 200)), Nothing, "an online change");
        assert_eq!(check(v(9, 50), first), KeepBoth, "an older local file");
        assert_eq!(check(first, v(9, 50)), KeepBoth, "an older online file");
        assert_eq!(check(v(9, 200), v(8, 300)), KeepBoth, "both changed");
        assert_eq!(check(v(9, 200), v(9, 200)), CompareContent, "the same");
        assert_eq!(check(v(9, 100), first), KeepBoth, "the same time");
        assert_eq!(check(first, v(9, 101)), KeepBoth, "the times are close");
        assert_eq!(check(v(4, 99), v(9, 300)), Nothing, "a time cut down");
        assert_eq!(check(v(4, 98), v(9, 300)), KeepBoth, "2 seconds");
        assert_eq!(
            check(ms(4, 100_500), v(9, 300)),
            KeepBoth,
            "an edit in the same second"
        );
        let mega = |here, online| before_resync(here, online, last, MEGA);
        assert_eq!(mega(v(9, 200), v(4, 900)), Nothing, "no usable time");
        assert_eq!(mega(first, v(9, 200)), Stop, "the old file would win");
        assert_eq!(mega(v(9, 200), v(8, 300)), Stop, "both changed");
    }

    /// Without a line in the lists: only the online version of a download can
    /// be known (`OnDemand::online_versions`).
    #[test]
    fn a_resync_without_lists_loses_no_edit() {
        let old = v(5, 1_000);
        let downloaded = Last {
            here: None,
            online: Some(old),
        };
        let safe = |here, online, last, provider| {
            before_resync(here, online, last, provider) == BeforeResync::Nothing
        };
        let edited = v(6, 1_300);
        assert!(safe(old, old, Last::default(), TIMES));
        assert!(safe(edited, old, downloaded, TIMES));
        // The online file changed too, or nobody knows.
        assert!(!safe(edited, v(7, 1_600), downloaded, TIMES));
        assert!(!safe(edited, v(7, 1_600), downloaded, MEGA));
        assert!(!safe(edited, old, Last::default(), TIMES));
        // The local file is older: only `computer_wins` keeps it.
        let older = v(6, 500);
        assert!(!safe(older, old, downloaded, TIMES));
        assert!(safe(older, old, downloaded, MEGA));
    }
}
