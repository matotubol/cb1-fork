//! Compressed, reusable covers named by the digest of the artwork URL.
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use ring::rand::{SecureRandom, SystemRandom};

use crate::{ArtworkKey, Error, Result};

pub(super) const MAX_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct Posters(PathBuf);

fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::Profile),
    };
    // A public cache can be modified by hand. Never follow a redirected
    // shard or an individual link when reading, writing or clearing covers.
    if m.is_symlink() {
        return Err(Error::Profile);
    }
    Ok(Some(m))
}

fn directory(path: &Path, create: bool) -> Result<bool> {
    if create
        && let Err(e) = fs::create_dir(path)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(Error::Profile);
    }
    match metadata(path)? {
        Some(m) if m.is_dir() => Ok(true),
        None if !create => Ok(false),
        _ => Err(Error::Profile),
    }
}

impl Posters {
    pub(super) fn open(public: &Path) -> Result<Self> {
        fs::create_dir_all(public).map_err(|_| Error::Profile)?;
        let root = public.join("posters");
        directory(&root, true)?;
        Ok(Self(root))
    }

    // One byte gives 256 lazy shards, averaging 391 files at 100k covers.
    // No directory listing or database scan is needed to look one up.
    pub(super) fn path(
        &self,
        key: ArtworkKey,
        create: bool,
    ) -> Result<Option<PathBuf>> {
        let name = key.hex();
        let shard = self.0.join(&name[..2]);
        if !directory(&self.0, create)? || !directory(&shard, create)? {
            return Ok(None);
        }
        let file = shard.join(name);
        if let Some(m) = metadata(&file)? {
            if !m.is_file() {
                return Err(Error::Profile);
            }
        } else if !create {
            return Ok(None);
        }
        Ok(Some(file))
    }

    pub(super) fn contains(&self, key: ArtworkKey) -> Result<bool> {
        Ok(self.path(key, false)?.is_some())
    }

    pub(super) fn load<T>(
        &self,
        key: ArtworkKey,
        decode: impl FnOnce(&[u8]) -> Result<T>,
    ) -> Result<Option<T>> {
        let Some(path) = self.path(key, false)? else { return Ok(None) };
        let mut bytes = Vec::new();
        File::open(&path)
            .map_err(|_| Error::Profile)?
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Profile)?;
        match decode(&bytes) {
            Ok(image) => Ok(Some(image)),
            Err(Error::Response) => {
                // Allow the normal artwork queue to repair a damaged file.
                fs::remove_file(path).map_err(|_| Error::Profile)?;
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    pub(super) fn store(&self, key: ArtworkKey, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() || bytes.len() > MAX_BYTES {
            return Err(Error::Response);
        }
        let path = self.path(key, true)?.expect("created shard");
        let mut nonce = [0; 8];
        SystemRandom::new().fill(&mut nonce).map_err(|_| Error::Profile)?;
        let temp = path
            .with_extension(format!("{:016x}.tmp", u64::from_ne_bytes(nonce)));
        let mut file = File::create_new(&temp).map_err(|_| Error::Profile)?;
        // A crash cannot publish a partially written image. The temporary
        // file lives on the same filesystem as its final name.
        let written = file.write_all(bytes).and_then(|_| file.sync_data());
        drop(file);
        if written.and_then(|_| fs::rename(&temp, &path)).is_err() {
            let _ = fs::remove_file(temp);
            return Err(Error::Profile);
        }
        Ok(())
    }

    pub(super) fn clear(&self) -> Result<()> {
        if !directory(&self.0, false)? {
            return Ok(());
        }
        // Only delete regular files matching our exact name and shard.
        // This leaves unrelated files, folders and the catalog untouched.
        for byte in 0..=u8::MAX {
            let prefix = format!("{byte:02x}");
            let dir = self.0.join(&prefix);
            if !directory(&dir, false)? {
                continue;
            }
            for entry in fs::read_dir(&dir).map_err(|_| Error::Profile)? {
                let entry = entry.map_err(|_| Error::Profile)?;
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if name.len() == 64
                    && name.starts_with(&prefix)
                    && name.bytes().all(|b| {
                        b.is_ascii_digit() || matches!(b, b'a'..=b'f')
                    })
                    && metadata(&entry.path())?.is_some_and(|m| m.is_file())
                {
                    fs::remove_file(entry.path())
                        .map_err(|_| Error::Profile)?;
                }
            }
            if let Err(e) = fs::remove_dir(&dir)
                && !matches!(
                    e.kind(),
                    ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty
                )
            {
                return Err(Error::Profile);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn paths_are_sharded_and_clear_leaves_unrelated_files() {
        let public = tempdir().unwrap();
        let store = Posters::open(public.path()).unwrap();
        let key = ArtworkKey::from_bytes([0xab; 32]);
        let shard = public.path().join("posters/ab");
        let path = shard.join("ab".repeat(32));
        assert!(!store.contains(key).unwrap());
        assert!(!shard.exists());
        store.store(key, b"poster").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"poster");
        assert!(store.contains(key).unwrap());
        assert_eq!(fs::read_dir(&shard).unwrap().count(), 1);
        let unrelated = [
            public.path().join("catalog.sqlite"),
            shard.join("do-not-delete"),
            shard.join("cd".repeat(32)),
            shard.join("ab".repeat(31)),
            shard.join(format!("ab{}", "X".repeat(62))),
        ];
        for file in &unrelated {
            fs::write(file, b"keep").unwrap();
        }
        store.clear().unwrap();
        store.clear().unwrap();
        assert!(!path.exists());
        for file in &unrelated {
            assert_eq!(fs::read(file).unwrap(), b"keep");
        }
    }

    #[test]
    fn malformed_files_can_be_repaired_and_invalid_writes_are_rejected() {
        let public = tempdir().unwrap();
        let store = Posters::open(public.path()).unwrap();
        let key = ArtworkKey::from_bytes([1; 32]);
        assert_eq!(store.store(key, &[]), Err(Error::Response));
        assert_eq!(
            store.store(key, &vec![0; MAX_BYTES + 1]),
            Err(Error::Response)
        );
        assert!(!store.contains(key).unwrap());
        store.store(key, b"bad").unwrap();
        assert_eq!(
            store.load(key, |_| Err::<(), _>(Error::Response)).unwrap(),
            None
        );
        assert!(!store.contains(key).unwrap());
        store.store(key, b"fixed").unwrap();
        assert_eq!(store.load(key, |bytes| Ok(bytes.len())).unwrap(), Some(5));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_linked_shards() {
        let public = tempdir().unwrap();
        let other = tempdir().unwrap();
        let store = Posters::open(public.path()).unwrap();
        let key = ArtworkKey::from_bytes([2; 32]);
        std::os::unix::fs::symlink(
            other.path(),
            public.path().join("posters/02"),
        )
        .unwrap();
        let file = other.path().join(key.hex());
        fs::write(&file, b"outside").unwrap();
        assert_eq!(store.contains(key), Err(Error::Profile));
        assert_eq!(store.store(key, b"replace"), Err(Error::Profile));
        assert_eq!(store.clear(), Err(Error::Profile));
        assert_eq!(fs::read(file).unwrap(), b"outside");
    }
}
