use super::*;
use anyhow::bail;
use std::io::{self, BufRead, BufReader};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Instant as WallClock;

const WAIT: Duration = Duration::from_secs(5);
const COMMIT: &str = "synthetic-commit";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Message {
    Writer,
    Owner,
    Recover(Id),
    Admitted(Id),
    Closing(Id),
    Continue,
    Acknowledged,
    PartialExclusion,
    Unconfirmed,
    Protected,
}

struct Channel(BufReader<UnixStream>);

impl Channel {
    fn new(socket: UnixStream) -> Result<Self> {
        socket.set_read_timeout(Some(WAIT))?;
        socket.set_write_timeout(Some(WAIT))?;
        Ok(Self(BufReader::new(socket)))
    }

    fn send(&mut self, message: Message) -> Result<()> {
        let mut bytes = serde_json::to_vec(&message)?;
        bytes.push(b'\n');
        self.0.get_mut().write_all(&bytes)?;
        Ok(())
    }

    fn receive(&mut self) -> Result<Message> {
        let mut bytes = Vec::new();
        (&mut self.0).take(256).read_until(b'\n', &mut bytes).context("read participant message")?;
        ensure!(bytes.last() == Some(&b'\n'), "incomplete participant message");
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn expect(&mut self, expected: Message) -> Result<()> {
        let actual = self.receive()?;
        ensure!(actual == expected, "expected {expected:?}, got {actual:?}");
        Ok(())
    }
}

struct Participant {
    process: Child,
    channel: Channel,
}

impl Participant {
    fn spawn(rig: &Rig, role: Message) -> Result<Self> {
        let (supervisor, participant) = UnixStream::pair()?;
        let channel = Channel::new(supervisor)?;
        let test_name = module_path!().split_once("::").context("expected a module path")?.1;
        let parent = std::process::id() as libc::pid_t;
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--ignored", "--exact", "--nocapture", &format!("{test_name}::participant")])
            .env_clear()
            .env("HOME", &rig.base)
            .env("GMAX_HOME", &rig.homes[0].path)
            .env("TMPDIR", &rig.base)
            .current_dir(&rig.base)
            .stdin(Stdio::from(OwnedFd::from(participant)))
            .stdout(Stdio::null());
        // SAFETY: The hook uses only async-signal-safe Linux operations and
        // returns an errno on failure. Tie the participant to the spawning
        // thread, including interruption of the supervisor test process.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
        let mut child = Self { process: command.spawn()?, channel };
        child.channel.send(role)?;
        Ok(child)
    }

    fn wait(&mut self) -> Result<ExitStatus> {
        let deadline = WallClock::now() + WAIT;
        loop {
            if let Some(status) = self.process.try_wait()? {
                return Ok(status);
            }
            ensure!(WallClock::now() < deadline, "participant did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn finish(mut self) -> Result<()> {
        let status = self.wait()?;
        ensure!(status.success(), "participant failed: {status}");
        Ok(())
    }

    fn interrupt(mut self) -> Result<()> {
        ensure!(self.process.try_wait()?.is_none(), "participant exited before interruption");
        self.process.kill()?;
        ensure!(self.wait()?.signal() == Some(libc::SIGKILL));
        Ok(())
    }
}

impl Drop for Participant {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

// The helper accepts only a socket from a parent running this same binary.
// Nothing on the wire can set a path. The only layout is the supervisor's
// freshly created, private current directory, with its existing pins/journal.
fn supervisor_channel() -> Result<(Channel, PathBuf)> {
    let socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut peer = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut size = std::mem::size_of_val(&peer) as libc::socklen_t;
    // SAFETY: `peer` and `size` provide the writable SO_PEERCRED result buffer.
    let status = unsafe {
        libc::getsockopt(socket.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED,
            std::ptr::from_mut(&mut peer).cast(), &mut size)
    };
    ensure!(status == 0 && size as usize == std::mem::size_of_val(&peer));
    ensure!(peer.pid > 1 && peer.pid == unsafe { libc::getppid() });
    let parent = fs::metadata(format!("/proc/{}/exe", peer.pid))?;
    let this = fs::metadata("/proc/self/exe")?;
    ensure!((parent.dev(), parent.ino()) == (this.dev(), this.ino()));

    let base = std::env::current_dir()?;
    let suffix = base.file_name().and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("gmax-preflight-"))
        .context("participant requires a disposable preflight fixture")?;
    ensure!(uuid::Uuid::parse_str(suffix)?.get_version_num() == 4);
    let entry = fs::symlink_metadata(&base)?;
    ensure!(entry.is_dir() && entry.mode() & 0o7777 == 0o700 && entry.uid() == peer.uid);
    Ok((Channel::new(socket)?, base))
}

#[tokio::test]
#[ignore = "only the coordinator process supervisor can launch this participant"]
async fn participant() -> Result<()> {
    let (mut channel, base) = supervisor_channel()?;
    let role = channel.receive()?;
    let rig = Rig::attach(&base, false)?;
    match role {
        Message::Writer => {
            let work = rig.admit(1, &rig.source.path, None)?;
            // The durable fixture write has occurred, but only complete()
            // can acknowledge it in the admission journal.
            work.dispatch(|| -> Result<()> {
                let home = &rig.homes[1];
                let mut file = home.create(COMMIT)?;
                file.write_all(b"synthetic write")?;
                file.sync_all()?;
                home.file.sync_all()?;
                Ok(())
            })??;
            channel.send(Message::Admitted(work.id))?;
            channel.expect(Message::Continue)?;
            ensure!(work.dispatch(|| ()).is_err(), "closed admission accepted a stale dispatch");
            work.complete()?;
            channel.send(Message::Acknowledged)
        }
        Message::Owner => {
            let owner = rig.begin().await?;
            channel.send(Message::Closing(owner.generation))?;
            channel.expect(Message::Continue)?;
            let checked = owner.drain(WAIT).await?;
            checked.verify()?;
            rig.reservations.reserve(&rig.digest)?;
            channel.send(Message::PartialExclusion)?;
            // Keep the owner and activity/store locks live until SIGKILL.
            bail!("interrupted owner unexpectedly received {:?}", channel.receive()?);
        }
        Message::Recover(operation) => {
            match rig.recover(operation)?.drain(WAIT).await {
                Ok(checked) => {
                    checked.exclude()?;
                    checked.reopen()?;
                    ensure!(rig.admit(1, &rig.source.path, None).is_err());
                    rig.admit(0, &rig.base.join("projects/other"), None)?.complete()?;
                    channel.send(Message::Protected)
                }
                Err(error) if error.to_string() == "participant completion unconfirmed" => {
                    channel.send(Message::Unconfirmed)
                }
                Err(error) => Err(error),
            }
        }
        _ => bail!("invalid participant role"),
    }
}

fn start_writer_and_owner(rig: &Rig) -> Result<(Participant, Id, Participant, Id)> {
    let mut writer = Participant::spawn(rig, Message::Writer)?;
    let Message::Admitted(task) = writer.channel.receive()? else {
        bail!("writer did not enter admission");
    };
    let mut owner = Participant::spawn(rig, Message::Owner)?;
    let Message::Closing(operation) = owner.channel.receive()? else {
        bail!("owner did not close admission");
    };
    Ok((writer, task, owner, operation))
}

#[test]
fn writer_exit_before_acknowledgement_keeps_fresh_owner_closed() -> Result<()> {
    let rig = Rig::new()?;
    let (writer, task, owner, operation) = start_writer_and_owner(&rig)?;
    assert!(rig.owner.exclusive().is_err());
    assert!(rig.activity.exclusive().is_err());
    assert!(rig.stores[1].exclusive().is_err());
    let sibling = rig.base.join("projects/other");
    assert!(rig.admit(0, &sibling, None).is_err());

    writer.interrupt()?;
    drop(rig.activity.exclusive()?);
    drop(rig.stores[1].exclusive()?);
    assert_eq!(fs::read(rig.homes[1].entry(COMMIT))?, b"synthetic write");
    owner.interrupt()?;

    let mut fresh = Participant::spawn(&rig, Message::Recover(operation))?;
    fresh.channel.expect(Message::Unconfirmed)?;
    fresh.finish()?;

    {
        let _mutex = rig.admission.exclusive()?;
        let state = rig.load()?;
        assert_eq!(state.phase, Phase::Draining);
        assert_eq!(state.generation, operation);
        assert_eq!(state.active, BTreeSet::from([task]));
    }
    assert!(metadata(&rig.reservations.entry(&rig.digest))?.is_none());
    assert!(metadata(&rig.source.entry(".gmax-private"))?.is_none());
    assert!(rig.admit(0, &sibling, None).is_err());
    Ok(())
}

#[test]
fn fresh_owner_recovers_after_writer_acknowledges_and_owner_exits() -> Result<()> {
    let rig = Rig::new()?;
    let (mut writer, _, mut owner, operation) = start_writer_and_owner(&rig)?;
    writer.channel.send(Message::Continue)?;
    writer.channel.expect(Message::Acknowledged)?;
    writer.finish()?;

    owner.channel.send(Message::Continue)?;
    owner.channel.expect(Message::PartialExclusion)?;
    assert!(rig.activity.exclusive().is_err());
    for store in &rig.stores {
        assert!(store.exclusive().is_err());
    }
    let host = rig.reservations.entry(&rig.digest);
    let original = fs::symlink_metadata(&host)?.ino();
    assert!(metadata(&rig.source.entry(".gmax-private"))?.is_none());
    owner.interrupt()?;

    let sibling = rig.base.join("projects/other");
    assert!(rig.admit(0, &sibling, None).is_err());
    let mut fresh = Participant::spawn(&rig, Message::Recover(operation))?;
    fresh.channel.expect(Message::Protected)?;
    fresh.finish()?;
    assert_eq!(fs::symlink_metadata(&host)?.ino(), original);
    assert!(rig.source.entry(".gmax-private").is_file());
    Ok(())
}
