use std::fs::{File, TryLockError};
use std::io;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{self, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::daemon::{HANDSHAKE_LIMIT, HANDSHAKE_TIMEOUT, INVOCATION};
use crate::project::{self, Selection};
use crate::protocol::{self, Handshake, Identity, Operation, Request, Response};
use crate::runtime::{Endpoint, verify_executable};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) enum Execution {
    Daemon(Response, Option<&'static str>),
    TreeUnavailable,
    /// No daemon received an `analyze`, which does not depend on one.
    DaemonUnavailable,
}

/// A daemon that waits for a request.
struct Ready {
    stream: UnixStream,
    tree: String,
    reason: Option<&'static str>,
    /// Holds client coordination.
    clients: File,
}

fn connect(endpoint: &Endpoint) -> io::Result<UnixStream> {
    let stream = UnixStream::connect(endpoint.socket())?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    Ok(stream)
}

/// The caller holds client coordination. A live owner may still be binding its socket.
fn existing(endpoint: &Endpoint, owner: &File) -> io::Result<Option<UnixStream>> {
    let start = Instant::now();
    loop {
        match owner.try_lock() {
            Ok(()) => {
                let result = endpoint
                    .authorize_launch("")
                    .and_then(|()| endpoint.clear_socket());
                owner.unlock()?;
                result?;
                return Ok(None);
            }
            Err(TryLockError::WouldBlock) => {}
            Err(error) => return Err(error.into()),
        }
        match connect(endpoint) {
            Ok(stream) => return Ok(Some(stream)),
            Err(error) if start.elapsed() >= STARTUP_TIMEOUT => return Err(error),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    }
}

fn drain(mut stream: UnixStream, owner: &File) -> io::Result<()> {
    protocol::send(&mut stream, &Handshake::Drain)?;
    stream.set_read_timeout(None)?;
    protocol::receive::<()>(&mut stream, HANDSHAKE_LIMIT)?;
    owner.lock()?;
    owner.unlock()
}

fn compatible(stream: &mut UnixStream) -> io::Result<bool> {
    protocol::send(stream, &Handshake::Identify)?;
    let identity: Identity = protocol::receive(stream, HANDSHAKE_LIMIT)?;
    Ok(identity.version == protocol::VERSION && identity.build == protocol::BUILD)
}

fn launch(
    selection: &Selection,
    endpoint: &Endpoint,
    owner: &File,
    installed: Option<&Path>,
) -> io::Result<()> {
    verify_executable(installed)?;
    let ticket = process::id().to_string();
    owner.lock()?;
    let result = endpoint.authorize_launch(&ticket);
    owner.unlock()?;
    result?;
    let mut child = Command::new("/proc/self/exe")
        .args([INVOCATION, &ticket])
        .args(&selection.console)
        .current_dir(&selection.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let started = Instant::now();
    loop {
        if let Ok(mut stream) = connect(endpoint) {
            if compatible(&mut stream)? {
                return Ok(());
            }
            return Err(io::Error::other("unexpected daemon identity"));
        }
        if child.try_wait()?.is_some() || started.elapsed() >= STARTUP_TIMEOUT {
            return Err(io::Error::other("daemon did not become ready"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Finds a compatible daemon or starts one, always with `renew`. Without a committed tree, there
/// is none.
fn prepare(selection: &Selection, renew: bool) -> Result<Option<Ready>, &'static str> {
    let installed = std::env::current_exe().ok();
    if project::tree(&selection.root).is_none() {
        return Ok(None);
    }
    let coordinate = || -> io::Result<_> {
        let endpoint = Endpoint::for_selection(selection)?;
        let clients = endpoint.file("client.lock")?;
        clients.lock()?;
        let owner = endpoint.file("owner.lock")?;
        Ok((endpoint, clients, owner))
    };
    let (endpoint, clients, owner) = coordinate().map_err(|_| "cannot coordinate daemon")?;
    // Resolve under admission coordination before starting the timed socket exchange.
    let Some(tree) = project::tree(&selection.root) else {
        return Ok(None);
    };
    let current = existing(&endpoint, &owner).map_err(|_| "cannot locate daemon")?;
    let reason = if let Some(mut stream) = current {
        if compatible(&mut stream).map_err(|_| "daemon compatibility exchange failed")? && !renew {
            return Ok(Some(Ready {
                stream,
                tree,
                reason: None,
                clients,
            }));
        }
        drop(stream);
        verify_executable(installed.as_deref()).map_err(|_| "installed executable changed")?;
        drain(
            connect(&endpoint).map_err(|_| "cannot connect for daemon drain")?,
            &owner,
        )
        .map_err(|_| "cannot drain daemon")?;
        "restarted"
    } else {
        "started"
    };
    launch(selection, &endpoint, &owner, installed.as_deref())
        .map_err(|_| "cannot start daemon")?;
    // A commit can have come during the wait for the previous daemon.
    let Some(tree) = project::tree(&selection.root) else {
        return Ok(None);
    };
    let mut stream = connect(&endpoint).map_err(|_| "cannot start daemon")?;
    if !compatible(&mut stream).map_err(|_| "daemon compatibility exchange failed")? {
        return Err("cannot start daemon");
    }
    Ok(Some(Ready {
        stream,
        tree,
        reason: Some(reason),
        clients,
    }))
}

pub(crate) fn execute(
    selection: &Selection,
    operation: Operation,
) -> Result<Execution, &'static str> {
    // A new daemon has the environment of this process.
    let analyze = matches!(operation, Operation::Analyze { .. });
    let Ready {
        mut stream,
        tree,
        reason,
        clients,
    } = match prepare(selection, analyze) {
        Ok(Some(ready)) => ready,
        Ok(None) => return Ok(Execution::TreeUnavailable),
        Err(_) if analyze => return Ok(Execution::DaemonUnavailable),
        Err(error) => return Err(error),
    };
    protocol::send(&mut stream, &Request::new(tree, operation))
        .map_err(|_| "daemon request failed")?;
    protocol::receive::<()>(&mut stream, HANDSHAKE_LIMIT).map_err(|_| "daemon admission failed")?;
    drop(clients);
    stream
        .set_read_timeout(None)
        .map_err(|_| "daemon transport failed")?;
    let result = protocol::receive(&mut stream, u32::MAX).map_err(|_| "daemon response failed")?;
    Ok(Execution::Daemon(result, reason))
}

pub(crate) fn stop(selection: &Selection) -> Result<&'static str, &'static str> {
    let stop = || -> io::Result<_> {
        let endpoint = Endpoint::for_selection(selection)?;
        let clients = endpoint.file("client.lock")?;
        clients.lock()?;
        let owner = endpoint.file("owner.lock")?;
        if let Some(stream) = existing(&endpoint, &owner)? {
            drain(stream, &owner)?;
            Ok("stopped")
        } else {
            Ok("absent")
        }
    };
    stop().map_err(|_| "cannot stop daemon")
}
