//! A backup that doesn't pin the log: SQLite's online backup, in steps, **from the writer's own
//! connection**, between jobs.
//!
//! A one-step backup (`Connection.backup(dest)`, what `Store.snapshot` does) holds one read
//! snapshot for the whole copy: seconds on a large Brain, while the log can't restart past it.
//! In steps, each step's read lock ends with the step. A step reading from another connection would
//! start again whenever the record changed under it, which a busy writer never stops doing. From the
//! writer's own connection, SQLite carries each commit into the copy as it goes, so the steps finish.
//! The steps run on the writer task outside any transaction, one per turn of its queue.

use std::path::{Path, PathBuf};
use std::time::Instant;

use rusqlite::{Connection, OpenFlags, ffi};

use super::{WriteError, sql};

/// Pages per step: a few MB, so a step is short beside the jobs it alternates with.
pub const STEP_PAGES: i32 = 1024;

/// How the copy's own database is opened: a new file, never the Brain.
const BACKUP_FLAGS: OpenFlags = OpenFlags::SQLITE_OPEN_READ_WRITE
    .union(OpenFlags::SQLITE_OPEN_CREATE)
    .union(OpenFlags::SQLITE_OPEN_NO_MUTEX);

/// A backup in progress, kept by the writer task between its steps.
pub(crate) struct Run {
    dest: Option<Connection>,
    handle: *mut ffi::sqlite3_backup,
    pub(crate) began: Instant,
    pub(crate) steps: u64,
}

// SAFETY: the handle is used only on the writer task's thread, which owns both connections.
unsafe impl Send for Run {}

/// What a finished backup did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupDone {
    pub path: PathBuf,
    pub pages: i64,
    pub steps: u64,
    pub millis: u64,
}

impl Run {
    /// Starts a copy of the writer's database into `path`, which must not exist.
    pub(crate) fn begin(
        source: &Connection,
        brain_db: &Path,
        path: &Path,
    ) -> Result<Run, WriteError> {
        let refused = |detail: String| WriteError::Refused { detail };
        if path.exists() {
            return Err(refused(format!("{} already exists", path.display())));
        }
        if path.canonicalize().ok() == brain_db.canonicalize().ok()
            || path.parent().and_then(|p| p.canonicalize().ok())
                == brain_db.parent().and_then(|p| p.canonicalize().ok())
                && path.file_name() == brain_db.file_name()
        {
            return Err(refused("a backup is never written over the Brain".into()));
        }
        let dest = Connection::open_with_flags(path, BACKUP_FLAGS).map_err(sql)?;
        let main = c"main".as_ptr();
        // SAFETY: both handles are open connections owned by this task; `finish` frees the handle.
        let handle =
            unsafe { ffi::sqlite3_backup_init(dest.handle(), main, source.handle(), main) };
        if handle.is_null() {
            return Err(refused(format!("the backup did not start: {}", unsafe {
                std::ffi::CStr::from_ptr(ffi::sqlite3_errmsg(dest.handle())).to_string_lossy()
            })));
        }
        Ok(Run {
            dest: Some(dest),
            handle,
            began: Instant::now(),
            steps: 0,
        })
    }

    /// One step. `Ok(Some(pages))` when the copy is complete.
    pub(crate) fn step(&mut self, pages: i32) -> Result<Option<i64>, WriteError> {
        self.steps += 1;
        // SAFETY: the handle is live until `finish`.
        let rc = unsafe { ffi::sqlite3_backup_step(self.handle, pages) };
        match rc {
            ffi::SQLITE_DONE => {
                let total = unsafe { ffi::sqlite3_backup_pagecount(self.handle) } as i64;
                self.finish()?;
                Ok(Some(total))
            }
            ffi::SQLITE_OK | ffi::SQLITE_BUSY | ffi::SQLITE_LOCKED => Ok(None),
            other => {
                let _ = self.finish();
                Err(WriteError::Sqlite {
                    detail: format!("the backup failed (SQLite {other})"),
                    code: other,
                })
            }
        }
    }

    fn finish(&mut self) -> Result<(), WriteError> {
        if self.handle.is_null() {
            return Ok(());
        }
        // SAFETY: frees the handle exactly once.
        let rc = unsafe { ffi::sqlite3_backup_finish(self.handle) };
        self.handle = std::ptr::null_mut();
        if let Some(dest) = self.dest.take() {
            let _ = dest.close();
        }
        if rc == ffi::SQLITE_OK {
            Ok(())
        } else {
            Err(WriteError::Sqlite {
                detail: format!("the backup did not finish cleanly (SQLite {rc})"),
                code: rc,
            })
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}
