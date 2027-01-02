//! Private analysis reports, retained independently of daemon snapshots.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::num::NonZeroU64;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::project::Provenance;

mod comparison;

pub(crate) type RunId = NonZeroU64;
const RETAIN: usize = 50;
const UNAVAILABLE: &str = "analysis history unavailable";

#[derive(Clone, Copy)]
pub(crate) enum Query {
    List,
    Read(RunId),
    Latest,
    Compare { to: RunId, from: RunId },
}

impl Query {
    pub(crate) fn requires_selection(self) -> bool {
        matches!(self, Self::List | Self::Latest)
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Run {
    pub(crate) id: RunId,
    project: String,
    selection: String,
    pub(crate) version: String,
    pub(crate) provenance: Provenance,
    pub(crate) report: Value,
    pub(crate) lost_inputs: Vec<Value>,
}

impl Run {
    pub(crate) fn metadata(&self) -> Value {
        json!({
            "time": datetime(self.provenance.time),
            "branch": self.provenance.branch,
            "commit": self.provenance.commit,
            "dirty": self.provenance.dirty,
            "php_version": self.report["php_version"],
            "symgraph_version": self.version,
        })
    }
}

/// Effective arguments are length-prefixed to distinguish their boundaries and order.
pub(crate) fn selection(console: &[String]) -> String {
    let mut digest = blake3::Hasher::new();
    for argument in console {
        digest.update(&(argument.len() as u64).to_le_bytes());
        digest.update(argument.as_bytes());
    }
    digest.finalize().to_hex().to_string()
}

/// Publishes a run and returns its ID even when later pruning fails.
pub(crate) fn save(
    root: &Path,
    selection: String,
    provenance: Provenance,
    report: &Value,
    lost_inputs: Vec<Value>,
) -> io::Result<(RunId, bool)> {
    let store = Store::open(root, true)?.ok_or_else(invalid)?;
    let lock = store.lock()?;
    lock.lock()?;
    let mut runs = store.runs()?;
    let last = match store.file("sequence", false) {
        Ok(mut file) => {
            let mut contents = String::new();
            file.read_to_string(&mut contents)?;
            contents.parse::<u64>().map_err(|_| invalid())?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error),
    };
    let last = runs.iter().map(|run| run.id.get()).fold(last, u64::max);
    let id = last
        .checked_add(1)
        .and_then(RunId::new)
        .ok_or_else(invalid)?;
    let run = Run {
        id,
        project: root.to_string_lossy().into_owned(),
        selection,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        provenance,
        report: report.clone(),
        lost_inputs,
    };
    // Reserve first. If report publication fails, the gap preserves monotonic IDs without
    // replacing or removing an earlier report.
    store.publish("sequence", |file| write!(file, "{id}"))?;
    store.publish(&filename(id), |file| {
        serde_json::to_writer(file, &run).map_err(Into::into)
    })?;
    runs.push(run);
    newest_first(&mut runs);
    let mut pruned = true;
    for run in runs.iter().skip(RETAIN) {
        pruned &= fs::remove_file(store.path().join(filename(run.id))).is_ok();
    }
    Ok((id, pruned))
}

pub(crate) fn list(root: &Path, selection: &str) -> Result<Vec<Run>, String> {
    let load = || -> io::Result<Vec<Run>> {
        let Some(store) = Store::open(root, false)? else {
            return Ok(Vec::new());
        };
        let lock = store.lock()?;
        lock.lock_shared()?;
        let mut runs = store.runs()?;
        runs.retain(|run| run.selection == selection);
        newest_first(&mut runs);
        Ok(runs)
    };
    load().map_err(|_| UNAVAILABLE.into())
}

pub(crate) fn read(root: &Path, id: RunId, selection: Option<&str>) -> Result<Run, String> {
    let store = Store::open(root, false)
        .map_err(|_| UNAVAILABLE)?
        .ok_or("unknown or expired analysis run")?;
    let lock = store.lock().map_err(|_| UNAVAILABLE)?;
    lock.lock_shared().map_err(|_| UNAVAILABLE)?;
    read_run(&store, id, selection)
}

pub(crate) fn compare(root: &Path, query: Query, selection: Option<&str>) -> Result<Value, String> {
    let (from, to) = match query {
        Query::Latest => {
            let mut runs = list(
                root,
                selection.expect("latest comparison requires a selection"),
            )?
            .into_iter();
            let insufficient =
                "analysis history needs two retained runs for this Console selection";
            let to = runs.next().ok_or(insufficient)?;
            let from = runs.next().ok_or(insufficient)?;
            (from, to)
        }
        Query::Compare { to, from } => {
            let store = Store::open(root, false)
                .map_err(|_| UNAVAILABLE)?
                .ok_or("unknown or expired analysis run")?;
            let lock = store.lock().map_err(|_| UNAVAILABLE)?;
            lock.lock_shared().map_err(|_| UNAVAILABLE)?;
            let from = read_run(&store, from, selection)?;
            let to = read_run(&store, to, Some(&from.selection))?;
            (from, to)
        }
        _ => unreachable!("comparison requires a pair of runs"),
    };
    Ok(comparison::between(&root.to_string_lossy(), &from, &to))
}

fn read_run(store: &Store, id: RunId, selection: Option<&str>) -> Result<Run, String> {
    let run = match store.run(id) {
        Ok(run) => run,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err("unknown or expired analysis run".into());
        }
        Err(_) => return Err(UNAVAILABLE.into()),
    };
    if selection.is_some_and(|selection| run.selection != selection) {
        return Err("analysis run belongs to a different Console selection".into());
    }
    Ok(run)
}

fn newest_first(runs: &mut [Run]) {
    runs.sort_by_key(|run| std::cmp::Reverse((run.provenance.time, run.id)));
}

pub(crate) fn parse_id(id: &str) -> Option<RunId> {
    id.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| id.parse().ok())
        .flatten()
}

fn filename(id: RunId) -> String {
    format!("{id}.json")
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

struct Store {
    project: String,
    directory: File,
    uid: u32,
}

impl Store {
    fn open(root: &Path, create: bool) -> io::Result<Option<Self>> {
        // SAFETY: geteuid has no arguments or caller obligations.
        let uid = unsafe { libc::geteuid() };
        let parent = Self::directory(
            &Path::new("/tmp").join(format!("symgraph-history-{uid}")),
            uid,
            create,
        )?;
        let Some(parent) = parent else {
            return Ok(None);
        };
        let digest = blake3::hash(root.as_os_str().as_encoded_bytes()).to_hex();
        let directory = Self::directory(&fd_path(&parent).join(digest.as_str()), uid, create)?;
        Ok(directory.map(|directory| Self {
            project: root.to_string_lossy().into_owned(),
            directory,
            uid,
        }))
    }

    fn directory(path: &Path, uid: u32, create: bool) -> io::Result<Option<File>> {
        if create {
            match DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        let directory = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(directory) => directory,
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let info = directory.metadata()?;
        if info.uid() != uid || info.mode() & 0o7777 != 0o700 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Some(directory))
    }

    fn path(&self) -> PathBuf {
        fd_path(&self.directory)
    }

    fn options(&self) -> OpenOptions {
        let mut options = OpenOptions::new();
        options
            .read(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        options
    }

    fn lock(&self) -> io::Result<File> {
        self.file("lock", true)
    }

    fn file(&self, name: &str, create: bool) -> io::Result<File> {
        let file = self
            .options()
            .write(create)
            .create(create)
            .open(self.path().join(name))?;
        let info = file.metadata()?;
        if !info.is_file()
            || info.uid() != self.uid
            || info.mode() & 0o7777 != 0o600
            || info.nlink() != 1
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(file)
    }

    fn run(&self, id: RunId) -> io::Result<Run> {
        let run: Run =
            serde_json::from_reader(io::BufReader::new(self.file(&filename(id), false)?))?;
        if run.id != id
            || run.project != self.project
            || !run.report["php_version"].is_string()
            || !run.report["findings"].is_array()
            || !run.report["checks"].is_array()
            || !run.report["undecided_templates"].is_array()
            || !run.report["total"].is_object()
            || !run.report["environment"].is_string()
            || run.report.get("run_id").is_some()
        {
            return Err(invalid());
        }
        Ok(run)
    }

    fn runs(&self) -> io::Result<Vec<Run>> {
        let mut runs = Vec::new();
        for entry in fs::read_dir(self.path())? {
            let name = entry?.file_name();
            let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
                continue;
            };
            let id = parse_id(id)
                .filter(|number| number.to_string() == id)
                .ok_or_else(invalid)?;
            runs.push(self.run(id)?);
        }
        Ok(runs)
    }

    fn publish(
        &self,
        name: &str,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        let directory = self.path();
        let pending = directory.join("pending");
        // A process interrupted before publication can leave this file behind.
        match self.file("pending", false) {
            Ok(_) => fs::remove_file(&pending)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut file = self.options().write(true).create_new(true).open(&pending)?;
        let result = write(&mut file)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&pending, directory.join(name)));
        if result.is_err() {
            let _ = fs::remove_file(pending);
        }
        result
    }
}

fn fd_path(file: &File) -> PathBuf {
    Path::new("/proc/self/fd").join(file.as_raw_fd().to_string())
}

/// Format the stored time in UTC with enough precision to distinguish rapid runs.
fn datetime(time: SystemTime) -> String {
    let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = duration.as_secs() as libc::time_t;
    let mut calendar = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: Both pointers are live, and gmtime_r initializes calendar on success.
    let Some(calendar) = (unsafe { libc::gmtime_r(&seconds, calendar.as_mut_ptr()).as_ref() })
    else {
        return seconds.to_string();
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}Z",
        calendar.tm_year + 1900,
        calendar.tm_mon + 1,
        calendar.tm_mday,
        calendar.tm_hour,
        calendar.tm_min,
        calendar.tm_sec,
        duration.subsec_nanos()
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn retention_uses_extraction_time_across_selections() {
        let root = Path::new("/tmp").join(format!(
            "symgraph-history-retention-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Some(store) = Store::open(&self.0, false).unwrap() {
                    let directory = store.path().read_link().unwrap();
                    for entry in fs::read_dir(&directory).unwrap() {
                        fs::remove_file(entry.unwrap().path()).unwrap();
                    }
                    fs::remove_dir(directory).unwrap();
                }
            }
        }
        let _cleanup = Cleanup(root.clone());
        let report = json!({
            "environment": "dev",
            "php_version": "8.6.0",
            "checks": [],
            "findings": [],
            "undecided_templates": [],
            "total": { "confirmed": 0, "possible": 0, "deprecated": 0 }
        });
        let publish = |seconds, selection: &str| {
            let provenance = Provenance {
                time: UNIX_EPOCH + Duration::from_secs(seconds),
                branch: None,
                commit: None,
                dirty: None,
            };
            let (id, pruned) = save(&root, selection.into(), provenance, &report, vec![]).unwrap();
            assert!(pruned);
            id
        };
        for i in 1..=RETAIN as u64 {
            assert_eq!(publish(i, "first").get(), i);
        }
        let oldest = RunId::new(1).unwrap();
        let second = RunId::new(2).unwrap();
        let at_limit = list(&root, "first").unwrap();
        assert_eq!(at_limit.len(), RETAIN);
        assert_eq!(at_limit.last().unwrap().id, oldest);

        let delayed = publish(0, "second");
        assert_eq!(delayed.get(), RETAIN as u64 + 1);
        assert!(read(&root, delayed, None).is_err());
        assert_eq!(read(&root, oldest, None).unwrap().id, oldest);

        // Same extraction time as the latest record. The higher publication ID sorts first.
        let tied = publish(RETAIN as u64, "first");
        assert!(tied > delayed);
        let newest = publish(RETAIN as u64 + 1, "second");
        assert!(newest > tied);
        assert_eq!(list(&root, "second").unwrap()[0].id, newest);
        let first = list(&root, "first").unwrap();
        assert_eq!(first.len(), RETAIN - 1);
        assert_eq!(first[0].id, tied);
        assert_eq!(first[1].id.get(), RETAIN as u64);
        assert!(read(&root, oldest, None).is_err());
        assert!(read(&root, second, None).is_err());
    }
}
