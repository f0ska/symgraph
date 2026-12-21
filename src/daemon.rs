mod cache;
#[cfg(test)]
mod tests;

use std::fs::TryLockError;
use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::application;
use crate::project::{self, Selection};
use crate::protocol::{self, Handshake, Identity, Operation, Output, Request, Response};
use crate::runtime::{Endpoint, verify_executable};

use cache::{BuildError, Cache};

pub(crate) const INVOCATION: &str = "--internal-daemon";
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const HANDSHAKE_LIMIT: u32 = 64 * 1024;
pub(crate) const REQUEST_LIMIT: u32 = 1024 * 1024;

const IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const ACCEPT_INTERVAL: Duration = Duration::from_millis(20);

struct Activity {
    workers: usize,
    idle_since: Instant,
}

impl Activity {
    fn start(activity: &Mutex<Self>) -> ActiveWork<'_> {
        activity.lock().unwrap().workers += 1;
        ActiveWork(activity)
    }
}

struct ActiveWork<'a>(&'a Mutex<Activity>);

impl Drop for ActiveWork<'_> {
    fn drop(&mut self) {
        let mut activity = self.0.lock().unwrap();
        activity.workers -= 1;
        if activity.workers == 0 {
            activity.idle_since = Instant::now();
        }
    }
}

pub(crate) fn run(selection: &Selection, ticket: &str) -> io::Result<()> {
    run_with_idle_timeout(selection, ticket, IDLE_TIMEOUT)
}

fn run_with_idle_timeout(
    selection: &Selection,
    ticket: &str,
    idle_timeout: Duration,
) -> io::Result<()> {
    let endpoint = Endpoint::for_selection(selection)?;
    let owner = endpoint.file("owner.lock")?;
    owner.try_lock().map_err(io::Error::from)?;
    verify_executable(std::env::current_exe().ok().as_deref())?;
    if endpoint.launch_ticket()? != ticket {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let clients = endpoint.file("client.lock")?;
    endpoint.clear_socket()?;
    let listener = UnixListener::bind(endpoint.socket())?;
    let cache = Arc::new(Cache::new());
    let activity = Mutex::new(Activity {
        workers: 0,
        idle_since: Instant::now(),
    });
    let drain: io::Result<Option<UnixStream>> = thread::scope(|scope| {
        let listener = listener;
        listener.set_nonblocking(true)?;
        let mut workers = Vec::new();
        loop {
            let mut index = 0;
            while index < workers.len() {
                let worker: &thread::ScopedJoinHandle<'_, ()> = &workers[index];
                if worker.is_finished() {
                    workers.swap_remove(index).join().unwrap();
                } else {
                    index += 1;
                }
            }

            let expired = {
                let activity = activity.lock().unwrap();
                activity.workers == 0 && activity.idle_since.elapsed() >= idle_timeout
            };
            if expired {
                // Admission runs on this thread. Once idle, only this thread can start work.
                // A coordinating client may be waiting for this listener or for ownership.
                match clients.try_lock() {
                    Ok(()) => return Ok(None),
                    Err(TryLockError::WouldBlock) => {}
                    Err(error) => return Err(error.into()),
                }
            }

            let mut stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(ACCEPT_INTERVAL);
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            let handshake = (|| {
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
                stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
                protocol::receive(&mut stream, HANDSHAKE_LIMIT)
            })();
            match handshake {
                Ok(Handshake::Drain) => {
                    drop(listener);
                    return Ok(Some(stream));
                }
                Ok(Handshake::Identify) => {}
                Err(_) => continue,
            }
            if protocol::send(
                &mut stream,
                &Identity {
                    version: protocol::VERSION,
                    build: protocol::BUILD.to_owned(),
                },
            )
            .is_err()
            {
                continue;
            }
            let Ok(Request {
                tree,
                operation,
                identity,
            }) = protocol::receive(&mut stream, REQUEST_LIMIT)
            else {
                continue;
            };
            if identity.version != protocol::VERSION || identity.build != protocol::BUILD {
                continue;
            }
            let response_work = Activity::start(&activity);
            let (access, build) = cache.admit(tree, matches!(operation, Operation::Rebuild));
            let _ = protocol::send(&mut stream, &());
            if build {
                let cache = Arc::clone(&cache);
                let build_work = Activity::start(&activity);
                workers.push(scope.spawn(move || {
                    let _work = build_work;
                    cache.build_pending(
                        || project::tree(&selection.root),
                        |timings| application::build(selection, timings),
                    );
                }));
            }
            workers.push(scope.spawn(move || {
                let _work = response_work;
                let (access, mut timings) = access.recv().unwrap();
                let (output, cache) = match access {
                    Ok((read, outcome)) => {
                        let output = match operation {
                            operation @ Operation::Query { .. } => {
                                let read = read.unwrap();
                                match application::query(read.graph(), &operation, &mut timings) {
                                    Ok(result) => Output::Query {
                                        stdout: result.stdout,
                                        diagnostics: result.diagnostics,
                                    },
                                    Err(error) => Output::Failed(error),
                                }
                            }
                            Operation::Rebuild => Output::Rebuilt,
                        };
                        (output, Some(outcome.to_owned()))
                    }
                    Err(error) => {
                        let output = match error {
                            BuildError::TreeUnavailable => Output::TreeUnavailable,
                            BuildError::TreeChanged => {
                                Output::Failed("committed tree changed before extraction".into())
                            }
                            BuildError::Source(error) => Output::Failed(error),
                        };
                        (output, None)
                    }
                };
                let _ = protocol::send(
                    &mut stream,
                    &Response {
                        output,
                        cache,
                        timings: timings
                            .into_iter()
                            .map(|(phase, elapsed)| (phase.to_owned(), elapsed))
                            .collect(),
                    },
                );
            }));
        }
    });
    let cleanup = endpoint.clear_socket();
    drop(owner);
    drop(clients);
    cleanup?;
    if let Some(mut stream) = drain? {
        protocol::send(&mut stream, &())?;
    }
    Ok(())
}
