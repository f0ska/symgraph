mod cache;

use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::application;
use crate::project;
use crate::protocol::{self, Handshake, Identity, Operation, Output, Request, Response};
use crate::runtime::{Endpoint, verify_executable};

use cache::{BuildError, Cache};

pub(crate) const INVOCATION: &str = "--internal-daemon";
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const HANDSHAKE_LIMIT: u32 = 64 * 1024;
pub(crate) const REQUEST_LIMIT: u32 = 1024 * 1024;

pub(crate) fn run(root: &Path, ticket: &str) -> io::Result<()> {
    let endpoint = Endpoint::for_root(root)?;
    let owner = endpoint.file("owner.lock")?;
    owner.try_lock().map_err(io::Error::from)?;
    verify_executable(std::env::current_exe().ok().as_deref())?;
    if endpoint.launch_ticket()? != ticket {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    endpoint.clear_socket()?;
    let listener = UnixListener::bind(endpoint.socket())?;
    let cache = Arc::new(Cache::new());
    let drain: io::Result<Option<UnixStream>> = thread::scope(|scope| {
        let mut workers = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream?;
            let mut index = 0;
            while index < workers.len() {
                let worker: &thread::ScopedJoinHandle<'_, ()> = &workers[index];
                if worker.is_finished() {
                    workers.swap_remove(index).join().unwrap();
                } else {
                    index += 1;
                }
            }

            let handshake = (|| {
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
            let (access, build) = cache.admit(tree, matches!(operation, Operation::Rebuild));
            let _ = protocol::send(&mut stream, &());
            if build {
                let cache = Arc::clone(&cache);
                workers.push(scope.spawn(move || {
                    cache.build_pending(
                        || project::tree(root),
                        |timings| application::build(root, timings),
                    );
                }));
            }
            workers.push(scope.spawn(move || {
                let (access, mut timings) = access.recv().unwrap();
                let (output, cache) = match access {
                    Ok((read, outcome)) => {
                        let output = match operation {
                            Operation::Query {
                                query,
                                subject,
                                limit,
                                offset,
                                diagnostics,
                            } => {
                                let read = read.unwrap();
                                match application::query(
                                    read.graph(),
                                    query.into(),
                                    &subject,
                                    limit,
                                    offset,
                                    diagnostics,
                                    &mut timings,
                                ) {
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
        Ok(None)
    });
    let cleanup = endpoint.clear_socket();
    drop(owner);
    cleanup?;
    if let Some(mut stream) = drain? {
        protocol::send(&mut stream, &())?;
    }
    Ok(())
}
