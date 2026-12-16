//! A permanent, unencrypted exclusion around an encrypted child. The host
//! reservation doubles as the recovery journal. Its name is a path digest.
use super::super::{MARKER, kernel, preflight::linux::{candidate, mount_id, open_parent}};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub fn nonce() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[derive(Serialize, Deserialize, Debug, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Provisioning,
    Opening,
    Active,
    Closing,
    Locked,
    Failed,
    Incomplete,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    id: String,
    filesystem: [u8; 16],
    wrapper: (u64, u32),
    home: (u64, u32),
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Record {
    schema: u8,
    provider: String,
    mode: String,
    binding: Binding,
    pub policy: Option<kernel::Policy>,
    pub phase: Phase,
    pub initialized: bool,
    pub verified: bool,
    pub generation: Option<String>,
}

impl Record {
    fn validate(&self, actual: &Binding) -> Result<()> {
        ensure!(self.schema == 1 && self.provider == "fscrypt-v2" && self.mode == "shared" && &self.binding == actual,
            "Storage identity mismatch.");
        ensure!(!self.initialized || self.policy.is_some());
        ensure!(!self.verified || self.initialized);
        ensure!(self.policy.as_ref().is_none_or(|p| p[0] == 2));
        if let Some(g) = &self.generation {
            ensure!(g.len() == 32 && g.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        match self.phase {
            Phase::Provisioning => ensure!(!self.verified),
            Phase::Opening => ensure!(self.initialized && self.generation.is_some()),
            Phase::Active => ensure!(self.verified && self.generation.is_some()),
            Phase::Locked => ensure!(self.generation.is_none() && self.initialized),
            Phase::Incomplete => ensure!(!self.initialized && self.generation.is_none() && self.policy.is_some()),
            Phase::Failed | Phase::Closing => ensure!(self.policy.is_some() && self.generation.is_none()),
        }
        Ok(())
    }
}

pub struct Store {
    pub id: String,
    path: PathBuf,
    pub wrapper: File,
    records: File,
    digest: String,
    binding: Binding,
}

// Only fixed internal names and validated opaque identifiers reach this helper.
pub(super) fn entry(dir: &File, name: &str) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(name)
}

pub(super) fn owned(file: &File, directory: bool) -> Result<()> {
    let m = file.metadata()?;
    // SAFETY: geteuid has no arguments.
    ensure!(m.uid() == unsafe { libc::geteuid() });
    if directory {
        ensure!(m.is_dir() && m.mode() & 0o7777 == 0o700);
    } else {
        ensure!(m.is_file() && m.mode() & 0o7777 == 0o600 && m.nlink() == 1);
    }
    Ok(())
}

pub(super) fn same_mount(a: &File, b: &File) -> Result<()> {
    ensure!(mount_id(a).context("Missing mount ID.")? == mount_id(b).context("Missing mount ID.")?);
    Ok(())
}

pub(super) fn child(dir: &File, name: &str) -> Result<File> {
    let sub = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(entry(dir, name))?;
    owned(&sub, true)?;
    same_mount(dir, &sub)?;
    Ok(sub)
}

pub(super) fn mkdir(dir: &File, name: &str) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(entry(dir, name))?;
    dir.sync_all()
}

fn records(create: bool) -> Result<File> {
    let home = PathBuf::from(crate::sys::host::home_dir());
    ensure!(home.is_absolute());
    let mut dir = open_parent(&home)?;
    for name in [".gmax", "protected-stores"] {
        if create && let Err(e) = mkdir(&dir, name) && e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e.into());
        }
        dir = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(entry(&dir, name))?;
        let m = dir.metadata()?;
        // SAFETY: geteuid has no arguments. Existing .gmax can be 0755.
        ensure!(m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o022 == 0);
    }
    owned(&dir, true)?;
    Ok(dir)
}

pub(super) fn write_new(dir: &File, name: &str, data: &[u8]) -> Result<()> {
    let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(entry(dir, name))?;
    owned(&f, false)?;
    f.write_all(data)?;
    f.sync_all()?;
    dir.sync_all()?;
    Ok(())
}

pub(super) fn read(dir: &File, name: &str) -> Result<Vec<u8>> {
    let f = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(entry(dir, name))?;
    owned(&f, false)?;
    same_mount(dir, &f)?;
    let mut bytes = Vec::new();
    f.take(4097).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 4096);
    Ok(bytes)
}

fn inode(dir: &File) -> Result<(u64, u32)> {
    Ok((dir.metadata()?.ino(), kernel::inode_version(dir)?))
}

fn identify(wrapper: &File, home: &File, id: &str) -> Result<Binding> {
    ensure!(read(wrapper, MARKER)? == id.as_bytes());
    Ok(Binding {
        id: id.to_owned(),
        filesystem: kernel::fs_uuid(wrapper)?,
        wrapper: inode(wrapper)?,
        home: inode(home)?,
    })
}

impl Store {
    pub(super) fn descriptors(&self) -> [i32; 2] {
        [self.wrapper.as_raw_fd(), self.records.as_raw_fd()]
    }

    pub fn open(parent: &Path, id: &str, create: bool) -> Result<Self> {
        let parent_fd = open_parent(parent)?;
        owned(&parent_fd, true)?;
        let base = fs::read_link(format!("/proc/self/fd/{}", parent_fd.as_raw_fd()))?;
        ensure!(base == std::path::absolute(parent)?);
        let path = base.join(id);
        let digest = crate::chunk::sha256_hex(path.to_str().context("Invalid path.")?.as_bytes());
        if create {
            ensure!(candidate(&parent_fd), "Parent is not a candidate. Run storage preflight for details.");
            ensure!(!base.starts_with(Path::new(&crate::sys::host::home_dir()).join(".gmax")),
                "Choose a separate parent outside the ordinary Gmax home.");
            ensure!(!crate::walk::private::blocked(base.to_str().context("Invalid path.")?));
            for ancestor in base.ancestors() {
                ensure!(!ancestor.join(".git").try_exists()?, "Choose a parent outside all checkouts.");
            }
        }
        let records = records(create)?;
        if create {
            // Establish the exclusion before the directory can be discovered.
            write_new(&records, &digest, b"")?;
            mkdir(&parent_fd, id)?;
        }
        let wrapper = child(&parent_fd, id)?;
        if create {
            wrapper.try_lock()?;
            write_new(&wrapper, MARKER, id.as_bytes())?;
            mkdir(&wrapper, "home")?;
        }
        let home = child(&wrapper, "home")?;
        let binding = identify(&wrapper, &home, id)?;
        let store = Self { id: id.to_owned(), path, wrapper, records, digest, binding };
        if create {
            ensure!(kernel::policy(&home)?.is_none());
            store.save(&Record {
                schema: 1, provider: "fscrypt-v2".into(), mode: "shared".into(),
                binding: identify(&store.wrapper, &home, id)?,
                phase: Phase::Provisioning, policy: None, initialized: false, verified: false, generation: None,
            })?;
        }
        Ok(store)
    }

    pub fn load(&self) -> Result<Record> {
        let bytes = read(&self.records, &self.digest)?;
        let r: Record = serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("Invalid recovery record."))?;
        r.validate(&self.binding)?;
        Ok(r)
    }

    pub fn save(&self, r: &Record) -> Result<()> {
        r.validate(&self.binding)?;
        let tmp = nonce();
        write_new(&self.records, &tmp, &serde_json::to_vec(r)?)?;
        fs::rename(entry(&self.records, &tmp), entry(&self.records, &self.digest))?;
        self.records.sync_all()?;
        Ok(())
    }

    pub fn home(&self) -> Result<File> {
        let current = open_parent(&self.path)?;
        same_mount(&current, &self.wrapper)?;
        ensure!(inode(&current)? == self.binding.wrapper);
        owned(&self.wrapper, true)?;
        let home = child(&self.wrapper, "home")?;
        ensure!(identify(&self.wrapper, &home, &self.id)? == self.binding);
        Ok(home)
    }

    pub fn check_identity(&self, dir: &File, initialize: bool) -> Result<()> {
        let identity = format!("gmax:shared:v1:{}", self.id);
        if initialize {
            ensure!(fs::read_dir(entry(dir, "."))?.next().is_none());
            write_new(dir, MARKER, identity.as_bytes())?;
        }
        ensure!(read(dir, MARKER)? == identity.as_bytes());
        for item in fs::read_dir(entry(dir, "."))? {
            let name = item?.file_name();
            if !initialize && name == super::database::ROOT {
                super::database::root(dir, &self.id)?;
            } else if !initialize && name == super::database::READY {
                super::database::check_stamp(dir, &self.id)?;
            } else {
                ensure!(name == MARKER);
            }
        }
        Ok(())
    }

    pub fn request_lock(&self, generation: &str) -> Result<()> {
        let name = format!("lock-{generation}");
        if !entry(&self.wrapper, &name).try_exists()? {
            write_new(&self.wrapper, &name, b"")?;
        }
        Ok(())
    }

    pub fn requested(&self, generation: &str) -> io::Result<bool> {
        entry(&self.wrapper, &format!("lock-{generation}")).try_exists()
    }

    pub fn clear_request(&self, generation: &str) {
        let _ = fs::remove_file(entry(&self.wrapper, &format!("lock-{generation}")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding() -> Binding {
        Binding { id: "ab".repeat(16), filesystem: [5; 16], wrapper: (42, 7), home: (43, 8) }
    }

    #[test]
    fn never_recover_another_home_or_a_different_mode() {
        let mut r = Record {
            schema: 1, provider: "fscrypt-v2".into(), mode: "shared".into(),
            binding: binding(), policy: None, phase: Phase::Provisioning,
            initialized: false, verified: false, generation: None,
        };
        assert!(r.validate(&binding()).is_ok());
        let mut actual = binding();
        actual.home.1 += 1;
        assert!(r.validate(&actual).is_err());
        actual = binding();
        actual.filesystem[0] += 1;
        assert!(r.validate(&actual).is_err());
        r.mode = "private".into();
        assert!(r.validate(&binding()).is_err());
        r.mode = "shared".into();
        r.phase = Phase::Active;
        assert!(r.validate(&binding()).is_err());
        r.generation = Some("../bad".into());
        r.phase = Phase::Opening;
        assert!(r.validate(&binding()).is_err());
    }

    #[test]
    fn reservation_is_bounded_and_cannot_follow_a_link() {
        let path = std::env::temp_dir().join(nonce());
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let dir = File::open(&path).unwrap();
        write_new(&dir, "record", b"synthetic").unwrap();
        assert!(write_new(&dir, "record", b"replacement").is_err());
        assert_eq!(read(&dir, "record").unwrap(), b"synthetic");
        std::os::unix::fs::symlink("record", path.join("alias")).unwrap();
        assert!(read(&dir, "alias").is_err());
        write_new(&dir, "oversize", &[0; 4097]).unwrap();
        assert!(read(&dir, "oversize").is_err());
        fs::remove_dir_all(path).unwrap();
    }
}
