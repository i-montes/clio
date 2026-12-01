//! The filter (design section 3): what a jail's `ssh` or `git` reaches instead of Clio's agent.
//!
//! Whoever holds the agent's own socket can also delete its keys, lock it and add keys of their
//! own. Through the filter a client can only list keys (11), ask for a signature (13) and bind
//! its session (27 with `session-bind@openssh.com`); every other request is answered failure (5)
//! and never reaches the agent. Each client gets its own connection to the agent, which keeps a
//! session's binding per connection.

use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;

/// The longest message either side may send (OpenSSH's own limit, 256 KiB).
pub const MAX_MESSAGE: usize = 256 * 1024;
/// `SSH_AGENT_FAILURE`, framed.
pub const FAILURE: [u8; 5] = [0, 0, 0, 1, 5];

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
pub fn relay(client: UnixStream, upstream: &Path) -> io::Result<()> {
    let agent = UnixStream::connect(upstream)?;
    // An error on either side is that side closing: both are closed on return.
    let _ = pump(client, agent);
    Ok(())
}

/// Accepts on `listener`, a thread per client; returns when `gone()` is true after a client
/// could not reach `upstream`.
pub fn serve(listener: UnixListener, upstream: PathBuf, gone: impl Fn() -> bool) -> io::Result<()> {
    for client in listener.incoming() {
        let client = client?;
        // Connected here rather than in the client's thread, so `gone` is asked at once.
        match UnixStream::connect(&upstream) {
            Ok(agent) => drop(thread::spawn(move || pump(client, agent))),
            Err(_) if gone() => return Ok(()),
            Err(_) => {}
        }
    }
    Ok(())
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
    let mut frame = vec![0; 4 + n];
    frame[..4].copy_from_slice(&len);
    from.read_exact(&mut frame[4..])?;
    Ok(Some(frame))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    const ANSWER: [u8; 5] = [0, 0, 0, 1, 6];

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

    /// The near end of a client that `relay` serves toward `upstream`.
    fn client(upstream: &Path) -> UnixStream {
        let (near, far) = UnixStream::pair().unwrap();
        let upstream = upstream.to_owned();
        thread::spawn(move || relay(far, &upstream));
        near
    }

    /// Sends one request and returns the whole answer, its length first.
    fn ask(c: &mut UnixStream, msg: &[u8]) -> Vec<u8> {
        c.write_all(&string(msg)).unwrap();
        let mut len = [0; 4];
        c.read_exact(&mut len).unwrap();
        let mut answer = vec![0; u32::from_be_bytes(len) as usize];
        c.read_exact(&mut answer).unwrap();
        [&len[..], &answer].concat()
    }

    fn string(s: &[u8]) -> Vec<u8> {
        [&(s.len() as u32).to_be_bytes()[..], s].concat()
    }

    fn eof(c: &mut UnixStream) -> bool {
        c.read_to_end(&mut Vec::new()).unwrap() == 0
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
    fn a_message_past_the_limit_closes_the_client() {
        let fake = fake();
        let mut c = client(&fake.path);
        c.write_all(&((MAX_MESSAGE + 1) as u32).to_be_bytes())
            .unwrap();
        assert!(eof(&mut c));
        assert!(fake.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn each_client_gets_its_own_upstream_connection() {
        let fake = fake();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("filter.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let upstream = fake.path.clone();
        thread::spawn(move || serve(listener, upstream, || false));

        let mut one = UnixStream::connect(&path).unwrap();
        let mut two = UnixStream::connect(&path).unwrap();
        assert_eq!(ask(&mut one, &[11]), ANSWER);
        assert_eq!(ask(&mut two, &[11]), ANSWER);
        assert_eq!(fake.conns.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_gone_agent_closes_the_client() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, far) = UnixStream::pair().unwrap();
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
        let path = dir.path().join("filter.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let asked = Arc::clone(&calls);
        let upstream = dir.path().join("none.sock");
        // Still there at the first failure, gone at the second.
        let server = thread::spawn(move || {
            serve(listener, upstream, move || {
                asked.fetch_add(1, Ordering::SeqCst) > 0
            })
        });

        assert!(eof(&mut UnixStream::connect(&path).unwrap()));
        assert!(eof(&mut UnixStream::connect(&path).unwrap()));
        server.join().unwrap().unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
