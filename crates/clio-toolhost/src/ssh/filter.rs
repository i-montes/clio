//! The filter (design section 3): what a jail's `ssh` or `git` reaches instead of Clio's agent.
//!
//! Whoever holds the agent's own socket can also delete its keys, lock it and add keys of their
//! own. Through the filter a client can only list keys (11), ask for a signature (13) and bind
//! its session (27 with `session-bind@openssh.com`); every other request is answered failure (5)
//! and never reaches the agent. Each client gets its own connection to the agent, which keeps a
//! session's binding per connection. Clients are hostile: their number is capped, a silent one
//! is closed, and none of them can end the filter for the others.

use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

/// The longest message either side may send (OpenSSH's own limit, 256 KiB).
pub const MAX_MESSAGE: usize = 256 * 1024;
/// `SSH_AGENT_FAILURE`, framed.
pub const FAILURE: [u8; 5] = [0, 0, 0, 1, 5];
/// Clients served at once; one more is closed at once.
pub const MAX_CLIENTS: usize = 64;
/// A client that sends nothing, or takes no answer, for this long is closed.
pub const CLIENT_IDLE: Duration = Duration::from_secs(60);
/// The pause after an accept that failed.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);

const REQUEST_IDENTITIES: u8 = 11;
const SIGN_REQUEST: u8 = 13;
const EXTENSION: u8 = 27;
const SESSION_BIND: &[u8] = b"session-bind@openssh.com";

/// The request (type byte first, no length) may reach the agent.
pub fn allowed(msg: &[u8]) -> bool {
    match msg.first() {
        Some(&(REQUEST_IDENTITIES | SIGN_REQUEST)) => true,
        Some(&EXTENSION) => {
            let Some(len) = msg.get(1..5) else {
                return false;
            };
            let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
            msg.get(5..5_usize.saturating_add(len)) == Some(SESSION_BIND)
        }
        _ => false,
    }
}

/// Serves one client: its own new connection to `upstream`, one request then one answer at a
/// time; a refused request gets `FAILURE`; returns when either side closes or a frame is longer
/// than `MAX_MESSAGE` (the client is then closed). `Err` when `upstream` does not accept.
/// A read or write timeout on `client` closes it when it stays silent, or takes no answer, that
/// long.
pub fn relay(client: UnixStream, upstream: &Path) -> io::Result<()> {
    let agent = UnixStream::connect(upstream)?;
    // An error on either side is that side closing: both are closed on return.
    let _ = pump(client, agent);
    Ok(())
}

/// Accepts on `listener`, a thread per client; returns when `gone()` is true after a client
/// could not reach `upstream`.
pub fn serve(listener: UnixListener, upstream: PathBuf, gone: impl Fn() -> bool) -> io::Result<()> {
    let wake = listener.local_addr()?.as_pathname().map(Path::to_path_buf);
    serve_with(listener.incoming(), wake, upstream, gone, CLIENT_IDLE);
    Ok(())
}

/// `serve` over any stream of accepted clients, with its idle time given. A client's thread that
/// could not reach the agent counts it in `failed` and connects to `wake` (the filter's own
/// socket), so `gone` is asked on this thread at once; that connection is closed unread.
pub(crate) fn serve_with(
    clients: impl Iterator<Item = io::Result<UnixStream>>,
    wake: Option<PathBuf>,
    upstream: PathBuf,
    gone: impl Fn() -> bool,
    idle: Duration,
) {
    let live = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicUsize::new(0));
    for client in clients {
        // An accept that failed (out of descriptors, say) is tried again after a pause: on Linux
        // the client stays queued, and trying again at once would spin.
        let Ok(client) = client else {
            thread::sleep(ACCEPT_BACKOFF);
            continue;
        };
        if failed.load(Ordering::SeqCst) > 0 {
            failed.fetch_sub(1, Ordering::SeqCst);
            if gone() {
                return;
            }
            continue;
        }
        if live.load(Ordering::SeqCst) >= MAX_CLIENTS
            || client.set_read_timeout(Some(idle)).is_err()
            || client.set_write_timeout(Some(idle)).is_err()
        {
            continue;
        }
        // Kept open until the place is given back, so a client that saw its end can be
        // followed at once by another.
        let Ok(keep) = client.try_clone() else {
            continue;
        };
        let place = Place::take(&live);
        let (upstream, failed, wake) = (upstream.clone(), Arc::clone(&failed), wake.clone());
        // On a failed spawn the closure is dropped: the client is closed, the place given back.
        let _ = thread::Builder::new().spawn(move || {
            if relay(client, &upstream).is_err() {
                failed.fetch_add(1, Ordering::SeqCst);
                if let Some(wake) = wake {
                    let _ = UnixStream::connect(wake);
                }
            }
            drop(place);
            drop(keep);
        });
    }
}

/// One live client, counted until dropped (a panic included).
struct Place(Arc<AtomicUsize>);

impl Place {
    fn take(live: &Arc<AtomicUsize>) -> Self {
        live.fetch_add(1, Ordering::SeqCst);
        Place(Arc::clone(live))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn pump(mut client: UnixStream, mut agent: UnixStream) -> io::Result<()> {
    while let Some(request) = frame(&mut client)? {
        if allowed(&request[4..]) {
            agent.write_all(&request)?;
            let Some(answer) = frame(&mut agent)? else {
                return Ok(());
            };
            client.write_all(&answer)?;
        } else {
            client.write_all(&FAILURE)?;
        }
    }
    Ok(())
}

/// One whole frame, its length first; `None` when it announces more than `MAX_MESSAGE`.
fn frame(from: &mut UnixStream) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0; 4];
    from.read_exact(&mut len)?;
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_MESSAGE {
        return Ok(None);
    }
    // Grows with the bytes that came, not with the length announced.
    let mut frame = len.to_vec();
    from.take(n as u64).read_to_end(&mut frame)?;
    if frame.len() < 4 + n {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some(frame))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc::{self, Receiver};
    use std::time::Instant;

    const ANSWER: [u8; 5] = [0, 0, 0, 1, 6];
    /// Only a guard against a test that would hang on a broken filter: a working one answers in
    /// microseconds, and nothing waits for this to pass.
    const GUARD: Duration = Duration::from_secs(30);

    /// A fake agent: records each request's type and the connections it accepted, and answers
    /// every request `ANSWER`.
    struct Fake {
        path: PathBuf,
        seen: Arc<Mutex<Vec<u8>>>,
        conns: Arc<AtomicUsize>,
        _dir: tempfile::TempDir,
    }

    fn fake() -> Fake {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (seen, conns) = (
            Arc::<Mutex<Vec<u8>>>::default(),
            Arc::<AtomicUsize>::default(),
        );
        let (s, c) = (Arc::clone(&seen), Arc::clone(&conns));
        thread::spawn(move || {
            for conn in listener.incoming() {
                let mut conn = conn.unwrap();
                c.fetch_add(1, Ordering::SeqCst);
                let s = Arc::clone(&s);
                thread::spawn(move || {
                    let mut len = [0; 4];
                    while conn.read_exact(&mut len).is_ok() {
                        let mut msg = vec![0; u32::from_be_bytes(len) as usize];
                        conn.read_exact(&mut msg).unwrap();
                        s.lock().unwrap().push(msg[0]);
                        conn.write_all(&ANSWER).unwrap();
                    }
                });
            }
        });
        Fake {
            path,
            seen,
            conns,
            _dir: dir,
        }
    }

    fn guarded(c: UnixStream) -> UnixStream {
        c.set_read_timeout(Some(GUARD)).unwrap();
        c
    }

    fn connect(path: &Path) -> UnixStream {
        guarded(UnixStream::connect(path).unwrap())
    }

    /// The near end of a client that `relay` serves toward `upstream`.
    fn client(upstream: &Path) -> UnixStream {
        let (near, far) = UnixStream::pair().unwrap();
        let upstream = upstream.to_owned();
        thread::spawn(move || relay(far, &upstream));
        guarded(near)
    }

    /// A filter served by `serve_with` in a thread: its socket, its folder, and what it returned.
    fn filter(
        upstream: PathBuf,
        gone: impl Fn() -> bool + Send + 'static,
        idle: Duration,
        accept_fails_first: bool,
    ) -> (PathBuf, tempfile::TempDir, Receiver<()>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("filter.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (done, ended) = mpsc::channel();
        let wake = Some(path.clone());
        thread::spawn(move || {
            let failure = accept_fails_first.then(|| Err(io::Error::from_raw_os_error(24)));
            let clients = failure.into_iter().chain(listener.incoming());
            serve_with(clients, wake, upstream, gone, idle);
            done.send(()).unwrap();
        });
        (path, dir, ended)
    }

    /// The whole answer, its length first; `None` when the filter closed instead.
    fn answer(c: &mut UnixStream) -> Option<Vec<u8>> {
        let mut len = [0; 4];
        c.read_exact(&mut len).ok()?;
        let mut answer = vec![0; u32::from_be_bytes(len) as usize];
        c.read_exact(&mut answer).ok()?;
        Some([&len[..], &answer].concat())
    }

    /// Sends one request and returns the whole answer.
    fn ask(c: &mut UnixStream, msg: &[u8]) -> Vec<u8> {
        c.write_all(&string(msg)).unwrap();
        answer(c).expect("an answer")
    }

    fn string(s: &[u8]) -> Vec<u8> {
        [&(s.len() as u32).to_be_bytes()[..], s].concat()
    }

    /// The filter closed `c`: end of stream, not the guard running out.
    fn eof(c: &mut UnixStream) -> bool {
        // Closed with bytes of ours unread, the far end resets instead of ending: closed too.
        // Anything else (the guard running out above all) fails the test.
        let mut rest = Vec::new();
        match c.read_to_end(&mut rest) {
            Ok(_) => rest.is_empty(),
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => rest.is_empty(),
            Err(e) => panic!("not closed: {e}"),
        }
    }

    #[test]
    fn only_list_sign_and_session_bind_pass() {
        let name = string(b"session-bind@openssh.com");
        assert!(allowed(&[11]));
        assert!(allowed(&[13, 0, 0, 0, 1, 7]));
        assert!(allowed(&[&[27][..], &name, &string(b"hostkey")].concat()));

        for t in (1..=10).chain(17..=26) {
            assert!(!allowed(&[t]), "type {t}");
        }
        assert!(!allowed(&[&[27][..], &string(b"query")].concat()));
        let (mut short, mut over) = (name.clone(), name);
        short[3] -= 1;
        over[3] += 1;
        assert!(!allowed(&[&[27][..], &short].concat()));
        assert!(!allowed(&[&[27][..], &over].concat()));
        // A longer name, all of it there.
        assert!(!allowed(
            &[&[27][..], &string(b"session-bind@openssh.comX")].concat()
        ));
        assert!(!allowed(
            &[&[27][..], &string(b"session-bind@openssh.com\0")].concat()
        ));
        assert!(!allowed(&[27, 0, 0]));
        assert!(!allowed(&[]));
        assert!(!allowed(&[200]));
    }

    #[test]
    fn a_refused_request_gets_failure_and_never_reaches_the_agent() {
        let fake = fake();
        let mut c = client(&fake.path);
        for msg in [
            vec![19],
            vec![17],
            vec![22],
            [&[27][..], &string(b"query")].concat(),
        ] {
            assert_eq!(ask(&mut c, &msg), FAILURE, "type {}", msg[0]);
        }
        // Each answer came back before the next request, so a forwarded one is recorded by now.
        assert!(fake.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn list_and_sign_are_relayed_with_the_agents_answer() {
        let fake = fake();
        let mut c = client(&fake.path);
        assert_eq!(ask(&mut c, &[11]), ANSWER);
        assert_eq!(ask(&mut c, &[13, 0, 0, 0, 1, 7]), ANSWER);
        assert_eq!(*fake.seen.lock().unwrap(), [11, 13]);
    }

    #[test]
    fn requests_are_judged_one_frame_at_a_time() {
        let fake = fake();
        let mut c = client(&fake.path);
        // A refused request and an allowed one in one write.
        c.write_all(&[string(&[19]), string(&[11])].concat())
            .unwrap();
        assert_eq!(answer(&mut c).unwrap(), FAILURE);
        assert_eq!(answer(&mut c).unwrap(), ANSWER);
        // One request in pieces, refused and then allowed.
        for (t, expected) in [(19, FAILURE), (11, ANSWER)] {
            for piece in string(&[t]).chunks(2) {
                c.write_all(piece).unwrap();
            }
            assert_eq!(answer(&mut c).unwrap(), expected);
        }
        assert_eq!(*fake.seen.lock().unwrap(), [11, 11]);
    }

    #[test]
    fn a_message_past_the_limit_closes_the_client() {
        let fake = fake();
        // At the limit it still passes.
        let mut c = client(&fake.path);
        let mut whole = string(&[11]);
        whole.resize(4 + MAX_MESSAGE, 0);
        whole[..4].copy_from_slice(&(MAX_MESSAGE as u32).to_be_bytes());
        c.write_all(&whole).unwrap();
        assert_eq!(answer(&mut c).unwrap(), ANSWER);

        // One byte past it, announced with no body: closed at once, nothing reaches the agent.
        let mut c = client(&fake.path);
        c.write_all(&((MAX_MESSAGE + 1) as u32).to_be_bytes())
            .unwrap();
        assert!(eof(&mut c));
        assert_eq!(*fake.seen.lock().unwrap(), [11]);
    }

    #[test]
    fn an_answer_past_the_limit_closes_the_client() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.sock");
        let listener = UnixListener::bind(&path).unwrap();
        thread::spawn(move || {
            let (mut agent, _) = listener.accept().unwrap();
            let mut request = [0; 5];
            agent.read_exact(&mut request).unwrap();
            agent
                .write_all(&((MAX_MESSAGE + 1) as u32).to_be_bytes())
                .unwrap();
            // Stays open until the filter lets go.
            let _ = agent.read_to_end(&mut Vec::new());
        });
        let mut c = client(&path);
        c.write_all(&string(&[11])).unwrap();
        assert!(eof(&mut c));
    }

    #[test]
    fn each_client_gets_its_own_upstream_connection() {
        let fake = fake();
        let (path, _dir, _ended) = filter(fake.path.clone(), || false, CLIENT_IDLE, false);

        let mut one = connect(&path);
        let mut two = connect(&path);
        assert_eq!(ask(&mut one, &[11]), ANSWER);
        assert_eq!(ask(&mut two, &[11]), ANSWER);
        assert_eq!(fake.conns.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_client_past_the_cap_is_closed_and_a_later_one_is_served() {
        let fake = fake();
        let (path, _dir, _ended) = filter(fake.path.clone(), || false, CLIENT_IDLE, false);
        let mut held: Vec<UnixStream> = (0..MAX_CLIENTS)
            .map(|_| {
                let mut c = connect(&path);
                assert_eq!(ask(&mut c, &[11]), ANSWER);
                c
            })
            .collect();
        assert!(eof(&mut connect(&path)));

        // One ends; once it has seen its end, its place is free.
        let mut one = held.pop().unwrap();
        one.shutdown(std::net::Shutdown::Write).unwrap();
        assert!(eof(&mut one));
        assert_eq!(ask(&mut connect(&path), &[11]), ANSWER);
    }

    #[test]
    fn a_failed_accept_does_not_end_the_filter() {
        let fake = fake();
        let start = Instant::now();
        let (path, _dir, _ended) = filter(fake.path.clone(), || true, CLIENT_IDLE, true);
        assert_eq!(ask(&mut connect(&path), &[11]), ANSWER);
        // A lower bound only: load can make it longer, never shorter.
        assert!(start.elapsed() >= ACCEPT_BACKOFF);
    }

    #[test]
    fn a_silent_client_is_closed() {
        let fake = fake();
        let idle = Duration::from_millis(10);
        let (path, _dir, _ended) = filter(fake.path.clone(), || false, idle, false);
        let mut c = connect(&path);
        // A length, and nothing after it (the filter may have closed already: that is fine).
        let _ = c.write_all(&5_u32.to_be_bytes());
        assert!(eof(&mut c));
        assert!(fake.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn a_client_that_takes_no_answer_is_closed() {
        // An agent whose every answer is as long as a message may be.
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent.sock");
        let listener = UnixListener::bind(&agent).unwrap();
        let (done, let_go) = mpsc::channel();
        thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut answer = vec![0; 4 + MAX_MESSAGE];
            answer[..4].copy_from_slice(&(MAX_MESSAGE as u32).to_be_bytes());
            answer[4] = 6;
            let mut request = [0; 5];
            while conn.read_exact(&mut request).is_ok() && conn.write_all(&answer).is_ok() {}
            done.send(()).unwrap();
        });

        // 1024 such answers (256 MiB) asked for, all of them before the filter reads one, and none
        // read: past any socket buffer, so the filter's write waits until its timeout closes the
        // client and lets go of the agent. The requests being there first, no read of the filter
        // waits, so it is the write timeout that ends it.
        let path = dir.path().join("filter.sock");
        let filter = UnixListener::bind(&path).unwrap();
        let mut c = connect(&path);
        c.write_all(&string(&[11]).repeat(1024)).unwrap();
        let idle = Duration::from_millis(10);
        thread::spawn(move || serve_with(filter.incoming(), None, agent, || false, idle));
        let_go.recv_timeout(GUARD).unwrap();
    }

    #[test]
    fn a_gone_agent_closes_the_client() {
        let dir = tempfile::tempdir().unwrap();
        let (c, far) = UnixStream::pair().unwrap();
        let mut c = guarded(c);
        assert!(relay(far, &dir.path().join("none.sock")).is_err());
        assert!(eof(&mut c));

        // The same with a request sent first, which the filter closes unread: the far end is
        // reset rather than ended, and that is closed too.
        let (c, far) = UnixStream::pair().unwrap();
        let mut c = guarded(c);
        c.write_all(&string(&[11])).unwrap();
        assert!(relay(far, &dir.path().join("none.sock")).is_err());
        assert!(eof(&mut c));

        // An agent that goes away in the middle: the client is closed, not left waiting.
        let path = dir.path().join("agent.sock");
        let listener = UnixListener::bind(&path).unwrap();
        thread::spawn(move || drop(listener.accept().unwrap()));
        let mut c = client(&path);
        c.write_all(&string(&[11])).unwrap();
        assert!(eof(&mut c));
    }

    #[test]
    fn serve_stops_when_the_agent_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let asked = Arc::clone(&calls);
        // Still there at the first failure, gone at the second.
        let gone = move || asked.fetch_add(1, Ordering::SeqCst) > 0;
        let (path, _filter_dir, ended) =
            filter(dir.path().join("none.sock"), gone, CLIENT_IDLE, false);

        assert!(eof(&mut connect(&path)));
        assert!(eof(&mut connect(&path)));
        ended.recv_timeout(GUARD).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
