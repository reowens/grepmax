//! Linux UAPI from linux/fscrypt.h and linux/fs.h. No raw keys cross this API.
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

pub type Policy = [u8; 24];

#[repr(C)]
struct Query {
    size: u64,
    bytes: Policy,
}

pub fn policy(dir: &File) -> io::Result<Option<Policy>> {
    let mut out = Query { size: 24, bytes: [0; 24] };
    // GET_ENCRYPTION_POLICY_EX encodes size + version (9 bytes) in the
    // request number, even though the output holds the entire v2 policy.
    let request = libc::_IOWR::<[u8; 9]>(b'f' as u32, 22);
    // SAFETY: the live directory fd and writable ABI buffer outlive ioctl.
    if unsafe { libc::ioctl(dir.as_raw_fd(), request, &mut out) } != 0 {
        let e = io::Error::last_os_error();
        return if e.raw_os_error() == Some(libc::ENODATA) { Ok(None) } else { Err(e) };
    }
    if out.bytes[0] == 2 && out.size != 24 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(out.bytes))
}

pub fn supported(policy: &Policy) -> bool {
    // v2, AES-256-XTS contents, AES-256-CTS filenames, padding flags only.
    policy[..3] == [2, 1, 4] && policy[3] & !3 == 0 && policy[4..8] == [0; 4]
}

pub fn fs_uuid(dir: &File) -> io::Result<[u8; 16]> {
    let mut data = [0u8; 17];
    let request = libc::_IOR::<[u8; 17]>(0x15, 0);
    // SAFETY: FS_IOC_GETFSUUID writes fsuuid2 (length and up to 16 bytes).
    if unsafe { libc::ioctl(dir.as_raw_fd(), request, &mut data) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if data[0] != 16 || data[1..] == [0; 16] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data[1..].try_into().unwrap())
}

pub fn inode_version(dir: &File) -> io::Result<u32> {
    let mut generation = 0u32;
    let request = libc::_IOR::<libc::c_long>(b'v' as u32, 1);
    // SAFETY: ext4 GETVERSION encodes long but writes the 32-bit generation.
    if unsafe { libc::ioctl(dir.as_raw_fd(), request, &mut generation) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(generation)
}

fn specifier<const N: usize>(policy: &Policy) -> io::Result<[u32; N]> {
    if policy[0] != 2 { return Err(io::ErrorKind::InvalidData.into()) }
    let mut words = [0u32; N];
    words[0] = 2; // FSCRYPT_KEY_SPEC_TYPE_IDENTIFIER
    for (dst, src) in words[2..6].iter_mut().zip(policy[8..].chunks_exact(4)) {
        *dst = u32::from_ne_bytes(src.try_into().unwrap());
    }
    Ok(words)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Absent,
    Owned,
    Shared,
    Other,
    Incomplete,
}

pub fn key(dir: &File, policy: &Policy) -> io::Result<Key> {
    // 10 words for the key specifier, 6 reserved, then status/flags/users.
    let mut status = specifier::<32>(policy)?;
    let request = libc::_IOWR::<[u32; 32]>(b'f' as u32, 26);
    // SAFETY: initialized fscrypt_get_key_status_arg, live filesystem fd.
    if unsafe { libc::ioctl(dir.as_raw_fd(), request, &mut status) } != 0 {
        return Err(io::Error::last_os_error());
    }
    match status[16] {
        1 => Ok(Key::Absent),
        2 if status[17] & 1 == 0 => Ok(Key::Other),
        2 if status[18] == 1 => Ok(Key::Owned),
        2 if status[18] > 1 => Ok(Key::Shared),
        3 => Ok(Key::Incomplete),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

pub fn close(dir: &File, policy: &Policy) -> io::Result<()> {
    confirm_close(|| key(dir, policy), || {
        let mut arg = specifier::<16>(policy)?;
        let request = libc::_IOWR::<[u32; 16]>(b'f' as u32, 24);
        // SAFETY: matching fscrypt_remove_key_arg. Only remove our claim.
        if unsafe { libc::ioctl(dir.as_raw_fd(), request, &mut arg) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(arg[10])
    })
}

fn confirm_close(mut status: impl FnMut() -> io::Result<Key>, mut remove: impl FnMut() -> io::Result<u32>) -> io::Result<()> {
    let mut state = status()?;
    for attempt in 0..2 {
        match state {
            Key::Absent => return Ok(()),
            Key::Other => return Err(io::ErrorKind::PermissionDenied.into()),
            Key::Owned | Key::Shared | Key::Incomplete => {}
        }
        let flags = remove()?;
        state = status()?;
        // OTHER_USERS and unknown flags never authorize a successful close.
        if flags & !1 != 0 { return Err(io::ErrorKind::PermissionDenied.into()) }
        if flags == 0 && state == Key::Absent { return Ok(()) }
        if attempt == 1 || (flags & 1 == 0 && state != Key::Incomplete) { break }
        // Allow asynchronous eviction to finish, then check again.
        std::thread::sleep(std::time::Duration::from_millis(100));
        state = status()?;
    }
    Err(io::ErrorKind::ResourceBusy.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_requires_absence_and_never_evicts_other_users() {
        use Key::*;
        let mut seq = [Owned, Incomplete, Incomplete, Absent].into_iter();
        assert!(confirm_close(|| Ok(seq.next().unwrap()), || Ok(0)).is_ok());
        assert!(confirm_close(|| Ok(Absent), || panic!()).is_ok());
        assert!(confirm_close(|| Ok(Other), || panic!()).is_err());
        assert!(confirm_close(|| Ok(Shared), || Ok(2)).is_err());
        assert!(confirm_close(|| Ok(Owned), || Ok(0)).is_err());
        let mut attempts = 0;
        assert!(confirm_close(|| Ok(Incomplete), || { attempts += 1; Ok(1) }).is_err());
        assert_eq!(attempts, 2);
    }

    #[test]
    fn only_the_selected_policy_and_identifier_are_used() {
        let mut p = [0u8; 24];
        p[..4].copy_from_slice(&[2, 1, 4, 3]);
        p[8..].fill(42);
        assert!(supported(&p));
        let words = specifier::<16>(&p).unwrap();
        assert_eq!(words[2..6], [u32::from_ne_bytes([42; 4]); 4]);
        assert_eq!(words[6..], [0; 10]);
        p[2] = 0;
        assert!(!supported(&p));
        p[0] = 0;
        assert!(specifier::<16>(&p).is_err());
    }
}
