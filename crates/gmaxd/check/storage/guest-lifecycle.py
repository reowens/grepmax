"""One lifecycle run inside a throwaway, networkless x86-64 Linux guest.

Invoke as guest root with python3 -ISBu. Requires prepared ext4 mounts
/data and /media2, an empty /home/owner (all three owned by UID 1000,
mode 0700), fscrypt v2 configured on /data, /usr/bin/gmax, proc, devpts
and a working mount command. Destroy the guest and its images afterwards.
Add gmax_focus=pdf-scratch on the guest command line to run only the
synthetic PDF, scratch and session replacement checks. That mode also
needs the PDF entry point, Bubblewrap and Poppler in the guest.
Use gmax_focus=database for the native database lifecycle only. This
requires Landlock ABI 3+, the actual LanceDB and LMDB engines and enough
free space for the disk policy (default 5 GiB on /data).
Use gmax_focus=project with a binary built with --cfg gmax_storage_guest
for the synthetic project only. It uses the same database prerequisites.
Use gmax_focus=commit with the same build for interrupted append recovery.
"""
import errno
import fcntl
import json
import os
import pty
import re
import select
import signal
import struct
import subprocess
import termios
import time
from pathlib import Path

if __name__ != '__main__' or not __debug__ or 'gmax_disposable=1' not in Path('/proc/cmdline').read_text().split():
    raise SystemExit('Only run in a dedicated disposable guest with assertions enabled')
if os.getuid() != 0 or len({os.stat(p).st_dev for p in ('/', '/data', '/media2')}) != 3:
    raise SystemExit('Require separate guest root, test and replacement filesystems')
if any(Path('/home/owner').iterdir()):
    raise SystemExit('Expected an empty synthetic home')

# Only the guest's mount helper keeps privileges. The provider and every
# fscrypt prompt run as an ordinary user with a fresh HOME.
requests, req = os.pipe()
ack, response = os.pipe()
if os.fork() == 0:
    os.close(req)
    os.close(ack)
    while cmd := os.read(requests, 1):
        if cmd == b'+':
            subprocess.run(['mount', '--bind', '/media2', '/data'], check=True)
        elif cmd == b'-':
            subprocess.run(['umount', '/data'], check=True)
        else:
            os._exit(1)
        os.write(response, b'1')
    os._exit(0)
os.close(requests)
os.close(response)
os.setgroups([])
os.setgid(1000)
os.setuid(1000)
os.environ.update(HOME='/home/owner', USER='owner', LOGNAME='owner')
os.chdir('/home/owner')
base = Path('/data')
binary = '/usr/bin/gmax'
secret = os.urandom(24).hex().encode()
wrong = os.urandom(24).hex().encode()
seen = []


def safe(output):
    assert secret not in output and wrong not in output, 'unexpected credential echo'
    return output.decode(errors='replace').strip()


def run(*args, ok=True):
    p = subprocess.run([binary, 'storage', *args], capture_output=True, timeout=16, stdin=subprocess.DEVNULL)
    out = safe(p.stdout + p.stderr)
    if (p.returncode == 0) != ok:
        raise RuntimeError((args[0], p.returncode, out))
    return out


def passed(case):
    seen.append(case)
    print('PASS', case)


class Session:
    def __init__(self, *args):
        self.pid, self.fd = pty.fork()
        if not self.pid:
            os.execv(binary, [binary, 'storage', *args])
        self.out = b''
        self.cursor = 0

    def read_until(self, text, raw=False):
        end = time.monotonic() + 12
        while time.monotonic() < end:
            pos = self.out.find(text, self.cursor)
            if pos != -1:
                if not raw or termios.tcgetattr(self.fd)[3] & (termios.ICANON | termios.ECHO) == 0:
                    self.cursor = pos + len(text)
                    return
            if select.select([self.fd], [], [], 0.02)[0]:
                try:
                    data = os.read(self.fd, 8192)
                except OSError as e:
                    if e.errno == errno.EIO:
                        break
                    raise
                if not data:
                    break
                self.out += data
        raise RuntimeError(('expected', text, safe(self.out)))

    def answer(self, prompt, value):
        # Wait for fscrypt to switch the terminal to raw, no-echo mode.
        self.read_until(prompt, raw=True)
        os.write(self.fd, value + b'\n')

    def wait(self, ok=True):
        end = time.monotonic() + 14
        while time.monotonic() < end:
            pid, code = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                while select.select([self.fd], [], [], 0)[0]:
                    try:
                        b = os.read(self.fd, 8192)
                    except OSError as e:
                        if e.errno == errno.EIO:
                            break
                        raise
                    if not b:
                        break
                    self.out += b
                result = safe(self.out)
                os.close(self.fd)
                if (code == 0) != ok:
                    raise RuntimeError((os.waitstatus_to_exitcode(code), result))
                return result
            time.sleep(0.03)
        raise RuntimeError(('timeout', safe(self.out)))

    def guard(self):
        children = Path(f'/proc/{self.pid}/task/{self.pid}/children').read_text().split()
        assert len(children) == 1
        return int(children[0])


def policy_for(fd):
    policy = bytearray(struct.pack('=Q24x', 24))
    fcntl.ioctl(fd, 0xc0096616, policy)
    assert policy[8:11] == bytes([2, 1, 4])
    return policy


def key():
    # Independent linux/fscrypt.h v2 policy and key status reads on amd64.
    fd = os.open(home, os.O_RDONLY | os.O_DIRECTORY)
    try:
        policy = policy_for(fd)
    finally:
        os.close(fd)
    state = bytearray(128)
    state[0] = 2
    state[8:24] = policy[16:32]
    fd = os.open(base, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.ioctl(fd, 0xc080661a, state)
    finally:
        os.close(fd)
    return struct.unpack_from('=III', state, 64)


def status(label, ok=True):
    output = run('status', base, sid, ok=ok)
    assert output.splitlines()[0] == sid + ' ' + label, output


def closed():
    assert key()[0] == 1, key()
    assert marker.name not in os.listdir(home)
    status('locked')


def unlock():
    s = Session('unlock', str(base), sid)
    s.answer(b'custom passphrase: ', secret)
    s.read_until(b'Press Enter to lock.')
    assert key() == (2, 1, 1), key()
    assert marker.read_text() == 'gmax:shared:v1:' + sid
    assert list(home.iterdir()) == [marker], 'unexpected named file after scratch verification'
    status('unlocked')
    return s


def wait_guard():
    fd = os.open(wrapper, os.O_RDONLY | os.O_DIRECTORY)
    try:
        end = time.monotonic() + 8
        while True:
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                return
            except BlockingIOError:
                if time.monotonic() >= end:
                    raise
                time.sleep(0.05)
    finally:
        os.close(fd)


def swap(command):
    os.write(req, command)
    assert os.read(ack, 1) == b'1'


def synthetic_pdf():
    p = subprocess.run([binary, 'pdf', 'demo', '--json'], stdin=subprocess.DEVNULL,
                       capture_output=True, timeout=20)
    assert p.returncode == 0, safe(p.stderr)
    doc = json.loads(p.stdout)
    assert doc['schemaVersion'] == 1 and doc['pageCount'] == len(doc['pages']) == 3
    assert re.fullmatch('[a-f0-9]{64}', doc['sha256'])
    a, b, c = doc['pages']
    assert [page['page'] for page in (a, b, c)] == [1, 2, 3]
    for page, date, value in [(a, '2025-03-10', '5.6'), (b, '2024-08-15', '5.4')]:
        assert page['method'] == 'native_text'
        assert (page['width'], page['height'], page['rotation']) == (612, 792, 0)
        words = [w['text'] for w in page['words']]
        assert words == page['text'].split()
        assert {date, value, 'HbA1c', '%', '4.0-5.6'} <= set(words), words
        assert all(0 <= w['left'] < 612 and 0 <= w['top'] < 792
                   and w['width'] > 0 and w['height'] > 0 for w in page['words'])
    assert '2024-08-15' not in a['text'] and '2025-03-10' not in b['text']
    assert '<0.01' not in a['text'] and '<0.01 mg/L' in ' '.join(b['text'].split())
    assert c['method'] == 'no_native_text' and not c['words'] and not c['text']
    assert not list(Path.cwd().iterdir())
    passed('synthetic PDF pages, dates, values, units, positions and graphics')


def scratch():
    directory = os.open(home, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fd = os.open('.', os.O_TMPFILE | os.O_EXCL | os.O_RDWR, 0o600, dir_fd=directory)
        try:
            assert policy_for(fd) == policy_for(directory)
            st = os.fstat(fd)
            assert (st.st_nlink, st.st_uid, st.st_mode & 0o7777) == (0, os.getuid(), 0o600)
            probe = b'GMAX_DISPOSABLE_SCRATCH_9cf67bc2'
            assert os.write(fd, probe) == len(probe)
            os.fsync(fd)
            assert os.pread(fd, len(probe), 0) == probe
            assert list(home.iterdir()) == [marker]
        finally:
            os.close(fd)
    finally:
        os.close(directory)
    assert list(home.iterdir()) == [marker]
    passed('unnamed scratch inherits v2 policy, persists a probe and leaves no entry')


def replace_session(s=None):
    if s is None:
        s = unlock()
    if focused:
        scratch()
    replacement_record = json.loads(record.read_bytes())
    replacement_record['generation'] = os.urandom(16).hex()
    temp = record.with_name('replacement')
    temp.write_text(json.dumps(replacement_record))
    temp.chmod(0o600)
    temp.replace(record)
    s.wait(False)
    assert key()[0] == 1
    assert json.loads(record.read_bytes()) == replacement_record
    status('recovery_required', ok=False)
    run('recover', base, sid)
    closed()
    passed('session replacement revokes access and preserves the new record')


def open_databases():
    s = Session('unlock', str(base), sid, '--database')
    s.answer(b'custom passphrase: ', secret)
    s.read_until(b'Encrypted databases open in the supervised session. Press Enter to lock.')
    supervisor = s.guard()
    worker, = Path(f'/proc/{supervisor}/task/{supervisor}/children').read_text().split()
    assert key() == (2, 1, 1)
    db = home / 'database'
    assert (home / 'database-initialized').read_text().startswith('gmax:shared:database:v1:' + sid + ':')
    assert (db / 'lancedb/chunks.lance').is_dir()
    assert (db / 'cache/meta.lmdb').stat().st_size > 0
    assert (db / 'scratch').is_dir()
    assert sorted(p.name for p in Path.cwd().iterdir()) == ['.gmax']
    with marker.open('rb') as f:
        expected = policy_for(f.fileno())
    for path in [db, *db.rglob('*')]:
        assert not path.is_symlink()
        assert path.stat().st_mode & 0o7777 == (0o700 if path.is_dir() else 0o600)
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
        try:
            assert policy_for(fd) == expected
        finally:
            os.close(fd)
    return s, int(worker)


def project_cases(commit=False):
    scratch = home / 'database/scratch'
    cases = [
        ('interrupt', None, 'lock reaped the writer inside LanceDB input processing'),
        ('retry', None, 'unchanged version allowed only the matching retry, interrupted before acknowledgement'),
        ('reconcile', 'verified', 'recovered the committed batch, rejected a changed vector and appended a second batch'),
        ('receipt', 'verified', 'both retries preserved the saved versions and exactly four rows after reopen'),
    ] if commit else [
        ('write', 'verified', 'bound the project, rejected a sibling path and found both chunks by vector'),
        ('cancel-write', 'batch-ready', 'lock cancelled a prepared append before LanceDB submission'),
        ('cancel-read', 'hits-ready', 'lock discarded a completed query before returning hits'),
        ('verify', 'verified', 'fresh unlock found exactly the original two chunks and their binding'),
    ]
    for request, signal_name, label in cases:
        session, worker = open_databases()
        signal_file = scratch / signal_name if signal_name else None
        assert all(not (scratch / name).exists() for name in ('request', 'verified', 'batch-ready', 'hits-ready'))
        # Publish one complete request only after the supervisor has verified
        # and stamped the database. No project bytes leave the worker.
        temp = scratch / 'request-new'
        with temp.open('xb') as f:
            os.fchmod(f.fileno(), 0o600)
            f.write(request.encode('ascii'))
        temp.rename(scratch / 'request')
        end = time.monotonic() + 16
        while True:
            status_file = Path(f'/proc/{worker}/status')
            if not status_file.exists() or time.monotonic() >= end:
                raise RuntimeError(('missing project signal', request, signal_name))
            if signal_file is None:
                # The engine callback stops the worker. Wait for the kernel
                # to report that state before issuing the real lock command.
                if re.search(r'^State:\s+T\b', status_file.read_text(), re.M):
                    break
            elif signal_file.exists():
                assert signal_file.stat().st_size == 0
                break
            time.sleep(0.02)
        assert 'orchard' not in record.read_text()
        assert not (Path('.gmax') / 'projects.json').exists()
        (scratch / 'request').unlink()
        if signal_file is not None:
            signal_file.unlink()
        run('lock', base, sid)
        output = session.wait(ok=signal_file is not None)
        if signal_file is None:
            assert 'forced shutdown' in output, output
        assert 'orchard' not in output and 'pear seeds' not in output
        assert not Path(f'/proc/{worker}').exists()
        closed()
        passed(label)
    print('COMMIT_COMPLETE' if commit else 'PROJECT_COMPLETE', len(seen))


def database_cases():
    data = home / 'database/cache/meta.lmdb'
    s, worker = open_databases()
    original = data.stat().st_ino
    run('lock', base, sid)
    s.wait()
    assert not Path(f'/proc/{worker}').exists()
    closed()
    passed('native reader, writer and metadata worker drained on external lock')

    s, worker = open_databases()
    assert data.stat().st_ino == original
    os.write(s.fd, b'\n')
    s.wait()
    assert not Path(f'/proc/{worker}').exists()
    closed()
    passed('fresh unlock reopens the same database and Enter closes it')

    s, worker = open_databases()
    os.kill(s.pid, signal.SIGKILL)
    s.wait(False)
    wait_guard()
    assert not Path(f'/proc/{worker}').exists()
    closed()
    passed('controller loss drains the database worker before closure')

    s, worker = open_databases()
    os.kill(worker, signal.SIGSTOP)
    os.write(s.fd, b'\n')
    s.wait(False)
    assert not Path(f'/proc/{worker}').exists()
    closed()
    passed('stalled worker is reaped and forced shutdown is reported')

    s, worker = open_databases()
    replace_session(s)
    assert not Path(f'/proc/{worker}').exists()

    s, worker = open_databases()
    os.kill(worker, signal.SIGKILL)
    s.wait(False)
    closed()
    passed('unexpected worker exit closes the key and fails the session')

    # Add an invalid entry while open. The next database admission must
    # reject it without following the link or falling back to an ordinary DB.
    s, worker = open_databases()
    (home / 'database/scratch/alias').symlink_to('/home/owner')
    os.write(s.fd, b'\n')
    s.wait()
    closed()
    s = Session('unlock', str(base), sid, '--database')
    s.answer(b'custom passphrase: ', secret)
    output = s.wait(False)
    assert 'database admission failed' in output and 'databases open in' not in output
    assert sorted(p.name for p in Path.cwd().iterdir()) == ['.gmax']
    closed()
    passed('symlink in encrypted scratch refuses database admission')

    # Provider-only inspection does not open either database. Simulate the
    # disappearance of the metadata file and let the identity check revoke it.
    s = Session('unlock', str(base), sid)
    s.answer(b'custom passphrase: ', secret)
    s.read_until(b'provider inspection only. Press Enter to lock.')
    (home / 'database/scratch/alias').unlink()
    data.rename(data.with_name('withheld'))
    s.wait(False)
    closed()
    s = Session('unlock', str(base), sid, '--database')
    s.answer(b'custom passphrase: ', secret)
    output = s.wait(False)
    assert 'databases open in' not in output
    closed()
    passed('missing metadata revokes inspection and blocks database recreation')
    print('DATABASE_COMPLETE', len(seen))


# No retries. A PDF failure still permits the independent storage checks.
selection = [arg for arg in Path('/proc/cmdline').read_text().split() if arg.startswith('gmax_focus=')]
assert selection in ([], ['gmax_focus=database'], ['gmax_focus=pdf-scratch'], ['gmax_focus=project'], ['gmax_focus=commit'])
focused = selection == ['gmax_focus=pdf-scratch']
if focused:
    try:
        synthetic_pdf()
    except Exception as error:
        print('FAIL synthetic PDF', repr(error))

report = json.loads(run('preflight', base, '--json'))
assert report['state'] == 'candidate', report
assert not Path('.gmax').exists()
if not selection:
    os.symlink(base, 'alias')
    assert 'unavailable' in run('preflight', 'alias', '--json', ok=False)
    passed('preflight and alias refusal')

s = Session('provision', str(base))
s.answer(b'no recovery copy): ', secret)
s.answer(b'custom passphrase: ', secret)
output = s.wait()
sid = re.search(r'Shared store ID ([0-9a-f]{32})', output)[1]
print('STORE', sid)
wrapper = base / sid
home = wrapper / 'home'
marker = home / '.gmax-protected-store'
record, = list(Path('.gmax/protected-stores').iterdir())
assert record.stat().st_mode & 0o777 == 0o600
assert wrapper.stat().st_mode & 0o777 == 0o700
assert home.stat().st_mode & 0o777 == 0o700
journal = json.loads(safe(record.read_bytes()))
assert journal['verified'] and journal['initialized'] and journal['phase'] == 'locked'
assert '/data' not in record.read_text()
closed()
if selection in (['gmax_focus=project'], ['gmax_focus=commit']):
    project_cases(commit=selection == ['gmax_focus=commit'])
    raise SystemExit(0)
if selection == ['gmax_focus=database']:
    database_cases()
    raise SystemExit(0)
if focused:
    replace_session()
    assert len(seen) == 3, seen
    print('FOCUSED_COMPLETE', len(seen))
    raise SystemExit(0)
passed('create, lock, fresh passphrase unlock and final closure')

s = Session('unlock', str(base), sid)
s.answer(b'custom passphrase: ', wrong)
s.wait(False)
closed()
passed('bad passphrase leaves key absent')

s = unlock()
assert 'busy' in run('unlock', base, sid, ok=False).lower()
os.write(s.fd, b'\n')
s.wait()
closed()
passed('foreground unlock, concurrent refusal and Enter lock')

s = unlock()
run('lock', base, sid)
s.wait()
closed()
passed('second-terminal lock')

replace_session()

s = Session('unlock', str(base), sid)
s.read_until(b'custom passphrase: ', raw=True)
run('lock', base, sid)
s.wait(False)
closed()
passed('cancel during password prompt')

s = unlock()
with marker.open() as handle:
    os.write(s.fd, b'\n')
    s.wait(False)
    status('lock_failed', ok=False)
    assert key()[0] == 3, key()
run('recover', base, sid)
closed()
passed('busy file fails closure, then recovery')

s = unlock()
os.kill(s.pid, signal.SIGKILL)
s.wait(False)
wait_guard()
closed()
passed('supervisor closes on controller death')

s = unlock()
os.kill(s.guard(), signal.SIGKILL)
s.wait(False)
wait_guard()
assert key()[0] == 2
status('recovery_required', ok=False)
assert 'recover' in run('unlock', base, sid, ok=False).lower()
passed('supervisor crash leaves visible orphan, fresh unlock denied')

replacement = Path('/media2') / sid
replacement.mkdir(mode=0o700)
(replacement / 'home').mkdir(mode=0o700)
(replacement / marker.name).write_bytes(sid.encode())
(replacement / marker.name).chmod(0o600)
previous = record.read_bytes()
swap(b'+')
try:
    run('recover', base, sid, ok=False)
    assert record.read_bytes() == previous
finally:
    swap(b'-')
assert key()[0] == 2
run('recover', base, sid)
closed()
passed('replacement device refused, recovery on original device')

s = unlock()
guard = s.guard()
os.kill(guard, signal.SIGSTOP)
os.kill(s.pid, signal.SIGKILL)
os.kill(guard, signal.SIGKILL)
s.wait(False)
wait_guard()
status('recovery_required', ok=False)
run('recover', base, sid)
closed()
passed('double crash and explicit recovery')

s = unlock()
os.write(s.fd, b'\n')
s.wait()
closed()
passed('fresh session after recovery')

print('LIFECYCLE_COMPLETE', len(seen))
