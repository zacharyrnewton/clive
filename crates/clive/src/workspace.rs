use crate::Result;
use nix::{
    fcntl::{AtFlags, OFlag, openat, renameat},
    sys::stat::Mode,
    unistd::{UnlinkatFlags, linkat, unlinkat},
};
use std::{
    fs::File,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

/// A directory authorized by the caller, pinned across renames.
pub struct Directory(File);

impl Directory {
    pub fn open(root: &Path) -> Result<Self> {
        let file = File::from(nix::fcntl::open(
            root,
            OFlag::O_DIRECTORY | OFlag::O_RDONLY | OFlag::O_CLOEXEC,
            Mode::empty(),
        )?);
        Ok(Self(file))
    }

    fn valid_name(name: &str) -> bool {
        !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\0'])
    }

    fn check(name: &str) -> Result<()> {
        if !Self::valid_name(name) {
            return Err("use a single non-hidden filename inside the workspace".into());
        }
        Ok(())
    }

    pub(crate) fn check_media_path(path: &str) -> Result<()> {
        if !path.split('/').all(Self::valid_name) {
            return Err(
                "use a relative media path without empty, hidden, . or .. components".into(),
            );
        }
        Ok(())
    }

    /// Open a regular file below the media root without following any symlinks.
    pub fn read_media(&self, mut path: &str) -> Result<File> {
        Self::check_media_path(path)?;
        let mut dir = self;
        let mut child;
        while let Some((name, rest)) = path.split_once('/') {
            child = Self(File::from(openat(
                &dir.0,
                name,
                OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                Mode::empty(),
            )?));
            dir = &child;
            path = rest;
        }
        dir.read(path)
    }

    /// Open a regular file directly in this directory without following symlinks.
    pub fn read(&self, name: &str) -> Result<File> {
        Self::check(name)?;
        let file = File::from(openat(
            &self.0,
            name,
            OFlag::O_RDONLY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK,
            Mode::empty(),
        )?);
        if !file.metadata()?.is_file() {
            return Err("only regular files are supported".into());
        }
        Ok(file)
    }

    /// Publish only after the writer succeeds. Never replace an existing entry.
    pub fn create<T>(&self, name: &str, write: impl FnOnce(File) -> Result<T>) -> Result<T> {
        if self.exists(name)? {
            return Err("destination exists, use a new name".into());
        }
        self.publish(name, false, write)
    }

    fn temporary(&self) -> Result<(String, File)> {
        static ID: AtomicU64 = AtomicU64::new(0);
        let (temp, file) = loop {
            let temp = format!(
                ".clive-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            );
            match openat(
                &self.0,
                temp.as_str(),
                OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_RDWR | OFlag::O_CLOEXEC,
                Mode::S_IRUSR | Mode::S_IWUSR,
            ) {
                Ok(fd) => break (temp, File::from(fd)),
                Err(nix::errno::Errno::EEXIST) => continue,
                Err(e) => return Err(e.into()),
            }
        };
        Ok((temp, file))
    }

    pub(crate) fn scratch(&self) -> Result<File> {
        let (temp, file) = self.temporary()?;
        unlinkat(&self.0, temp.as_str(), UnlinkatFlags::NoRemoveDir)?;
        Ok(file)
    }

    pub(crate) fn publish<T>(
        &self,
        name: &str,
        replace: bool,
        write: impl FnOnce(File) -> Result<T>,
    ) -> Result<T> {
        Self::check(name)?;
        let (temp, file) = self.temporary()?;
        let link = |to: &str| linkat(&self.0, temp.as_str(), &self.0, to, AtFlags::empty());
        let unlink = |path: &str| unlinkat(&self.0, path, UnlinkatFlags::NoRemoveDir);
        let result = (|| {
            if !replace {
                let probe = format!("{temp}.link");
                link(&probe)
                    .map_err(|e| format!("cannot create hard links in work directory: {e}"))?;
                unlink(&probe)?;
            }
            let data = write(file.try_clone()?)?;
            file.sync_all()?;
            if replace {
                renameat(&self.0, temp.as_str(), &self.0, name)?;
            } else {
                link(name)?;
            }
            Ok(data)
        })();
        let _ = unlink(&temp);
        if result.is_ok() {
            let _ = self.0.sync_all();
        }
        result
    }

    pub(crate) fn lock(&self) -> Result<File> {
        let lock = File::from(openat(
            &self.0,
            ".",
            OFlag::O_RDONLY | OFlag::O_CLOEXEC,
            Mode::empty(),
        )?);
        lock.lock()?;
        Ok(lock)
    }

    pub(crate) fn exists(&self, name: &str) -> Result<bool> {
        Self::check(name)?;
        match nix::sys::stat::fstatat(&self.0, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Err(nix::errno::Errno::ENOENT) => Ok(false),
            Ok(_) => Ok(true),
            Err(e) => Err(e.into()),
        }
    }
}
