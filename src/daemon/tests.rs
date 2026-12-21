use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

const TEST_IDLE: Duration = Duration::from_millis(400);

struct Fixture {
    selection: Selection,
    endpoint: Endpoint,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "symgraph-idle-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        let selection = Selection {
            root,
            console: vec!["sh".into(), "console.sh".into()],
        };
        let endpoint = Endpoint::for_selection(&selection).unwrap();
        endpoint.authorize_launch("test").unwrap();
        Self {
            selection,
            endpoint,
        }
    }

    fn start<'scope>(&'scope self, scope: &'scope thread::Scope<'scope, '_>) -> Running<'scope> {
        scope.spawn(|| run_with_idle_timeout(&self.selection, "test", TEST_IDLE).unwrap());
        let running = Running(&self.endpoint);
        wait_for(|| self.endpoint.socket().exists());
        running
    }

    fn connect(&self) -> UnixStream {
        let stream = UnixStream::connect(self.endpoint.socket()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
    }

    fn lock_client(&self) -> fs::File {
        let client = self.endpoint.file("client.lock").unwrap();
        client.lock().unwrap();
        client
    }

    fn identify(&self) -> UnixStream {
        let mut stream = self.connect();
        protocol::send(&mut stream, &Handshake::Identify).unwrap();
        let identity: Identity = protocol::receive(&mut stream, HANDSHAKE_LIMIT).unwrap();
        assert_eq!(identity.version, protocol::VERSION);
        stream
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.endpoint.socket().parent().unwrap());
        let _ = fs::remove_dir_all(&self.selection.root);
    }
}

// A failed assertion still needs to let the scoped daemon thread exit.
struct Running<'a>(&'a Endpoint);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if let Ok(mut stream) = UnixStream::connect(self.0.socket()) {
            let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
            let _ = protocol::send(&mut stream, &Handshake::Drain);
        }
    }
}

fn wait_for(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "condition timed out"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn git(root: &Path, arguments: &[&str]) {
    let output = Command::new("git")
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(arguments)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(output.status.success(), "fixture Git command failed");
}

#[test]
fn idle_daemon_cleans_up_without_another_connection() {
    let fixture = Fixture::new();
    thread::scope(|scope| {
        let _daemon = fixture.start(scope);
        wait_for(|| !fixture.endpoint.socket().exists());
    });
    assert_eq!(crate::client::stop(&fixture.selection), Ok("absent"));
}

#[test]
fn coordinated_client_can_drain_after_idle_deadline() {
    let fixture = Fixture::new();
    thread::scope(|scope| {
        let _client = fixture.lock_client();
        let _daemon = fixture.start(scope);
        drop(fixture.identify());
        thread::sleep(TEST_IDLE * 2);
        let mut stream = fixture.connect();
        protocol::send(&mut stream, &Handshake::Drain).unwrap();
        protocol::receive::<()>(&mut stream, HANDSHAKE_LIMIT).unwrap();
        assert!(!fixture.endpoint.socket().exists());
    });
}

#[test]
fn long_running_failed_build_starts_a_fresh_idle_interval() {
    let fixture = Fixture::new();
    let root = &fixture.selection.root;
    git(root, &["init", "--quiet"]);
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "Fixture",
        ],
    );
    fs::write(root.join("composer.json"), "{}").unwrap();
    fs::write(
        root.join("console.sh"),
        ": > started\nattempt=0\nwhile [ \"$attempt\" -lt 200 ]; do\n  [ -f finish ] && break\n  attempt=$((attempt + 1))\n  sleep .02\ndone\nexit 1\n",
    )
    .unwrap();

    thread::scope(|scope| {
        let client = fixture.lock_client();
        let _daemon = fixture.start(scope);
        let mut stream = fixture.identify();
        let tree = project::tree(root).unwrap();
        protocol::send(&mut stream, &Request::new(tree, Operation::Rebuild)).unwrap();
        protocol::receive::<()>(&mut stream, HANDSHAKE_LIMIT).unwrap();
        drop(client);

        wait_for(|| root.join("started").exists());
        thread::sleep(TEST_IDLE * 2);
        assert!(fixture.endpoint.socket().exists());
        fs::write(root.join("finish"), "").unwrap();
        let response: Response = protocol::receive(&mut stream, HANDSHAKE_LIMIT).unwrap();
        assert!(
            matches!(response.output, Output::Failed(error) if error.contains("Console command failed"))
        );

        thread::sleep(TEST_IDLE / 2);
        assert!(fixture.endpoint.socket().exists());
        wait_for(|| !fixture.endpoint.socket().exists());
    });
}
