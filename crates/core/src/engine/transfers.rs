//! The jobs of `on_demand`: the actions that need the provider. Each job runs
//! on its own thread and changes one file. It reads the versions again just
//! before it overwrites or deletes something, and does nothing when one
//! changed: the next sync decides again.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use jiff::Timestamp;
use serde_json::{Value, json};

use crate::conflicts::{self, Conflict, ConflictCopy};
use crate::i18n::t;
use crate::ondemand::{self, LastFile, Local, Stamp};
use crate::rclone::Client;
use crate::reconcile::{Abilities, Side, SizeTime, changed_online};
use crate::snapshot::{ChangeKind, FileChange};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Work {
    /// Only the new name online (`Job::rename`).
    Rename,
    Upload,
    Download,
    DeleteOnline,
    /// Finds out if both versions have the same content (`Outcome::different`).
    Compare {
        keeps_name: Side,
    },
    /// The local version keeps the name. The online version gets the name
    /// `copy`, which is free on both sides, and downloads.
    KeepBoth {
        copy: String,
    },
}

/// One file and what to do with it.
#[derive(Clone, Debug)]
pub(super) struct Job {
    /// The path, with the name of the provider for a file that is online.
    pub path: String,
    /// The path with the name on the disk.
    pub here: String,
    /// The name online until now, when only the letter case differs.
    pub rename: Option<String>,
    /// The versions that the plan saw. None: no file.
    pub stamp: Option<Stamp>,
    pub online: Option<SizeTime>,
    pub work: Work,
    /// The original path, when this is the upload of a conflict copy.
    pub conflict: Option<String>,
    /// False for a file of bisync (`Engine::upload_before_resync`).
    pub on_demand: bool,
}

/// The result of a job. What succeeded before a failure counts too.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    pub synced: Vec<(String, LastFile)>,
    pub gone: Vec<String>,
    pub changes: Vec<FileChange>,
    pub conflict: Option<Conflict>,
    /// `Work::Compare` found two different versions.
    pub different: Option<Side>,
    pub error: Option<String>,
}

/// What the threads of one sync share.
pub(super) struct Worker {
    pub client: Client,
    pub remote_fs: String,
    pub local_dir: PathBuf,
    pub provider: Abilities,
    /// The rclone statistics group of this sync.
    pub group: String,
    pub stop: Arc<AtomicBool>,
}

impl Worker {
    pub fn run(&self, job: &Job) -> Outcome {
        let mut out = Outcome::default();
        if let Err(e) = self.work(job, &mut out) {
            out.error = Some(format!("{e:#}"));
        }
        out
    }

    fn work(&self, job: &Job, out: &mut Outcome) -> Result<()> {
        if let Some(from) = &job.rename {
            if !self.is_online(from, job.online)? {
                return Ok(());
            }
            self.move_online(from, &job.path)?;
        }
        match &job.work {
            Work::Rename => {
                if let (Some(here), Some(online)) = (job.stamp, self.stat(&job.path)?) {
                    out.synced.push((job.path.clone(), last(here, online)));
                }
            }
            Work::Upload => self.upload(job, job.online, out)?,
            Work::Download => {
                self.download(&job.path, &job.here, job.stamp, job.online, out)?;
            }
            Work::DeleteOnline => self.delete(job, out)?,
            Work::Compare { keeps_name } => self.compare(job, *keeps_name, out)?,
            Work::KeepBoth { copy } => {
                if !self.is_online(&job.path, job.online)? || self.stat(copy)?.is_some() {
                    return Ok(());
                }
                self.move_online(&job.path, copy)?;
                let online = self.stat(copy)?;
                out.conflict = Some(Conflict {
                    path: job.here.clone(),
                    copies: vec![ConflictCopy {
                        path: copy.clone(),
                        from: Some(conflicts::Side::Online),
                    }],
                });
                if self.download(copy, copy, None, online, out)? {
                    let copied = out.changes.last_mut().expect("the download");
                    copied.kind = ChangeKind::Conflict;
                }
                self.upload(job, None, out)?;
            }
        }
        Ok(())
    }

    /// The local file goes online, in place of the version `expected`.
    fn upload(&self, job: &Job, expected: Option<SizeTime>, out: &mut Outcome) -> Result<()> {
        let Some(stamp) = job.stamp else {
            return Ok(());
        };
        if !self.is_online(&job.path, expected)?
            || ondemand::stamp(&self.local_dir, &job.here) != Some(stamp)
        {
            return Ok(());
        }
        let local = self.local_dir.to_string_lossy();
        self.copy(&local, &job.here, &self.remote_fs, &job.path, json!({}))?;
        let online = self
            .stat(&job.path)?
            .filter(|online| online.0 == stamp.len)
            .with_context(|| t("the file changed during the transfer"))?;
        out.synced.push((job.path.clone(), last(stamp, online)));
        out.changes.push(FileChange {
            kind: match job.conflict {
                Some(_) => ChangeKind::Conflict,
                None => ChangeKind::Uploaded,
            },
            path: job.here.clone(),
        });
        out.conflict = out
            .conflict
            .take()
            .or(job.conflict.as_ref().map(|original| Conflict {
                path: original.clone(),
                copies: vec![ConflictCopy {
                    path: job.here.clone(),
                    from: Some(conflicts::Side::Here),
                }],
            }));
        Ok(())
    }

    /// The online file comes here, in place of the version `expected`. False
    /// when one of the versions changed.
    fn download(
        &self,
        path: &str,
        here: &str,
        expected: Option<Stamp>,
        online: Option<SizeTime>,
        out: &mut Outcome,
    ) -> Result<bool> {
        let Some(version) = online else {
            return Ok(false);
        };
        self.fetch(path, here, version)?;
        let complete = self.is_online(path, online)?
            && ondemand::finish_update(&self.local_dir, here, expected)?;
        if !complete {
            ondemand::remove_partial(&self.local_dir, here);
            return Ok(false);
        }
        let stamp = ondemand::stamp(&self.local_dir, here)
            .with_context(|| t("the file changed during the transfer"))?;
        out.synced.push((path.to_string(), last(stamp, version)));
        out.changes.push(FileChange {
            kind: ChangeKind::Downloaded,
            path: here.to_string(),
        });
        Ok(true)
    }

    /// Downloads `path` to the partial file of `here`.
    fn fetch(&self, path: &str, here: &str, version: SizeTime) -> Result<()> {
        ondemand::remove_partial(&self.local_dir, here);
        let partial = ondemand::partial_path(here);
        let local = self.local_dir.to_string_lossy();
        // The target is a temporary file already (`Inplace`).
        let config = json!({ "Inplace": true });
        let copied = self.copy(&self.remote_fs, path, &local, &partial, config);
        let size = ondemand::stamp(&self.local_dir, &partial).map(|s| s.len);
        if let Err(e) = copied.and_then(|()| match size == Some(version.0) {
            true => Ok(()),
            false => Err(anyhow!(t("the file changed during the transfer"))),
        }) {
            ondemand::remove_partial(&self.local_dir, here);
            return Err(e);
        }
        Ok(())
    }

    fn delete(&self, job: &Job, out: &mut Outcome) -> Result<()> {
        let missing = |path: &str| ondemand::local_kind(&self.local_dir, path) == Local::Missing;
        if !self.is_online(&job.path, job.online)?
            || !missing(&job.path)
            || !missing(&format!("{}{}", job.path, ondemand::SUFFIX))
        {
            return Ok(());
        }
        self.client.call(
            "operations/deletefile",
            json!({ "fs": self.remote_fs, "remote": job.path }),
        )?;
        out.gone.push(job.path.clone());
        out.changes.push(FileChange {
            kind: ChangeKind::DeletedOnline,
            path: job.path.clone(),
        });
        Ok(())
    }

    /// The hash of the provider tells it, else a download of the online file.
    fn compare(&self, job: &Job, keeps_name: Side, out: &mut Outcome) -> Result<()> {
        let (Some(stamp), Some(online)) = (job.stamp, job.online) else {
            return Ok(());
        };
        let same = match self.same_hash(&job.path, &job.here)? {
            Some(same) => same,
            None => {
                self.fetch(&job.path, &job.here, online)?;
                let same = ondemand::same_as_partial(&self.local_dir, &job.here);
                ondemand::remove_partial(&self.local_dir, &job.here);
                same?
            }
        };
        if ondemand::stamp(&self.local_dir, &job.here) != Some(stamp)
            || !self.is_online(&job.path, job.online)?
        {
            return Ok(());
        }
        if same {
            out.synced.push((job.path.clone(), last(stamp, online)));
        } else {
            out.different = Some(keeps_name);
        }
        Ok(())
    }

    /// None when the provider has no hash of the file.
    fn same_hash(&self, path: &str, here: &str) -> Result<Option<bool>> {
        let v = self.client.call(
            "operations/stat",
            json!({ "fs": self.remote_fs, "remote": path, "opt": { "showHash": true } }),
        )?;
        let hashes = v["item"]["Hashes"].as_object();
        let Some((kind, online)) = hashes.into_iter().flatten().find_map(|(kind, value)| {
            let value = value.as_str().filter(|v| !v.is_empty())?;
            Some((kind, value))
        }) else {
            return Ok(None);
        };
        let v = self.client.call(
            "operations/hashsumfile",
            json!({ "fs": self.local_dir, "remote": here, "hashType": kind }),
        )?;
        let here = v["hash"].as_str().unwrap_or_default();
        Ok(Some(!here.is_empty() && here.eq_ignore_ascii_case(online)))
    }

    /// True when the online file is still the version `expected`.
    fn is_online(&self, path: &str, expected: Option<SizeTime>) -> Result<bool> {
        Ok(match (self.stat(path)?, expected) {
            (None, None) => true,
            (Some(now), Some(expected)) => !changed_online(now, expected, self.provider),
            _ => false,
        })
    }

    fn stat(&self, path: &str) -> Result<Option<SizeTime>> {
        stat(&self.client, &self.remote_fs, path)
    }

    fn move_online(&self, from: &str, to: &str) -> Result<()> {
        let mut from = from.to_string();
        for step in ondemand::rename_steps(&from, to) {
            self.client.call(
                "operations/movefile",
                json!({
                    "srcFs": self.remote_fs,
                    "srcRemote": from,
                    "dstFs": self.remote_fs,
                    "dstRemote": step,
                }),
            )?;
            from = step;
        }
        Ok(())
    }

    /// Copies one file, and waits for the end of the rclone job.
    fn copy(&self, from: &str, source: &str, to: &str, target: &str, config: Value) -> Result<()> {
        let mut params = json!({
            "srcFs": from,
            "srcRemote": source,
            "dstFs": to,
            "dstRemote": target,
            "_async": true,
            "_group": self.group,
            "_config": config,
        });
        if self.provider.computer_wins {
            // Without times and hashes, rclone skips a changed file that
            // keeps its size (issue #48).
            params["_config"]["IgnoreTimes"] = json!(true);
        }
        let v = self.client.call("operations/copyfile", params)?;
        let job = v["jobid"]
            .as_i64()
            .with_context(|| t("rclone did not return a job id"))?;
        let mut wait = Duration::from_millis(10);
        loop {
            let status = self.client.call("job/status", json!({ "jobid": job }))?;
            if status["finished"].as_bool().unwrap_or(false) {
                if status["success"].as_bool().unwrap_or(false) {
                    return Ok(());
                }
                bail!("{}", status["error"].as_str().unwrap_or("unknown error"));
            }
            if self.stop.load(Ordering::Relaxed) {
                let _ = self.client.call("job/stop", json!({ "jobid": job }));
                bail!("stopped");
            }
            thread::sleep(wait);
            wait = (wait * 2).min(Duration::from_millis(300));
        }
    }
}

/// The version of a file online. None when no file is there. An error when
/// the provider gives no size or time.
pub(super) fn stat(client: &Client, fs: &str, path: &str) -> Result<Option<SizeTime>> {
    let mut v = client.call("operations/stat", json!({ "fs": fs, "remote": path }))?;
    let item = v["item"].take();
    if item.is_null() || item["IsDir"].as_bool() == Some(true) {
        return Ok(None);
    }
    version(&item)
        .map(Some)
        .with_context(|| t("the provider gave no modification time"))
}

/// The version in an entry of `operations/list` or `operations/stat`.
pub(super) fn version(item: &Value) -> Option<SizeTime> {
    Some((
        item["Size"].as_u64()?,
        item["ModTime"].as_str()?.parse().ok()?,
    ))
}

fn last(here: Stamp, online: SizeTime) -> LastFile {
    LastFile {
        // Without a usable time, the file counts as changed at the next sync.
        here: Some(here.version().unwrap_or((here.len, Timestamp::UNIX_EPOCH))),
        online: Some(online),
    }
}
