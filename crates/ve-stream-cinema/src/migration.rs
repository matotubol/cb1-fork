//! Import the minimum private state once, under the destination browser lock.
use std::{
    fs::{self, File},
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::Path,
};

use rusqlite::{Connection, OpenFlags, params};
use tempfile::NamedTempFile;

use crate::{Error, Result, auth};

const NAME: &str = "stream-cinema.sqlite";

fn regular_file(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        _ => Err(Error::Profile),
    }
}

pub(super) fn prepare(dir: &Path, legacy: Option<&Path>) -> Result<()> {
    let destination = dir.join(NAME);
    // Never open a link to the original database for writing. Sign-out
    // writes a new auth record and must never resurrect the old login.
    match fs::symlink_metadata(&destination) {
        Ok(meta) if meta.is_file() && meta.nlink() == 1 => return Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        _ => return Err(Error::Profile),
    }
    let Some(legacy) = legacy else { return Ok(()) };
    let source = legacy.join(NAME);
    if !regular_file(&source)? {
        return Ok(());
    }

    // VideoEngine owns this lock for its whole browser lifetime. Neither
    // create it nor ask SQLite to recover a dirty source in place.
    let lock = legacy.join("browser.lock");
    let _guard = if regular_file(&lock)? {
        let file = File::open(lock).map_err(|_| Error::Profile)?;
        file.try_lock().map_err(|_| Error::Busy)?;
        Some(file)
    } else {
        None
    };
    for suffix in ["-wal", "-journal"] {
        if regular_file(&legacy.join(format!("{NAME}{suffix}")))? {
            return Err(Error::Busy);
        }
    }
    let mut uri =
        url::Url::from_file_path(&source).map_err(|_| Error::Profile)?;
    uri.set_query(Some("immutable=1"));
    let old = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;

    // Only the profile table is required. Preserve device, account,
    // approval, pending operation and wait deadline together. Never copy
    // credentials from settings.json, phone grants or arbitrary pages.
    let stage = NamedTempFile::new_in(dir).map_err(|_| Error::Profile)?;
    {
        let mut new = Connection::open(stage.path())?;
        let tx = new.transaction()?;
        tx.execute_batch(
            "CREATE TABLE profile(name TEXT PRIMARY KEY, value BLOB NOT NULL)",
        )?;
        let mut query = old.prepare(
            "SELECT name,value FROM profile
             WHERE name IN ('auth','wait')
                OR name GLOB 'profiles/*' OR name GLOB 'library/*'",
        )?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let bytes: Vec<u8> = row.get(1)?;
            match name.as_str() {
                "auth" => {
                    let state = serde_json::from_slice::<auth::State>(&bytes)
                        .map_err(|_| Error::Profile)?;
                    if state.uid.is_empty() {
                        return Err(Error::Profile);
                    }
                }
                "wait" => {
                    serde_json::from_slice::<u64>(&bytes)
                        .map_err(|_| Error::Profile)?;
                }
                _ => {}
            }
            tx.execute(
                "INSERT INTO profile VALUES (?,?)",
                params![name, bytes],
            )?;
        }
        tx.commit()?;
    }
    stage.persist_noclobber(destination).map_err(|_| Error::Profile)?;
    Ok(())
}
