use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

const TEST_IDLE: Duration = Duration::from_millis(400);

struct Fixture {
    selection: Selection,
    endpoint: Endpoint,
    /// Holds the application in a subdirectory.
    directory: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "symgraph-idle-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        let root = directory.join("website");
        fs::create_dir_all(&root).unwrap();
        let selection = Selection {
            root,
            console: vec!["sh".into(), "console.sh".into()],
        };
        let endpoint = Endpoint::for_selection(&selection).unwrap();
        endpoint.authorize_launch("test").unwrap();
        Self {
            directory,
            selection,
            endpoint,
        }
    }

    fn start<'scope>(
        &'scope self,
        scope: &'scope thread::Scope<'scope, '_>,
        idle: Duration,
    ) -> Running<'scope> {
        scope.spawn(move || run_with_idle_timeout(&self.selection, "test", idle).unwrap());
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
        let _ = fs::remove_dir_all(&self.directory);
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

fn commit(root: &Path) {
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
}

#[test]
fn idle_daemon_cleans_up_without_another_connection() {
    let fixture = Fixture::new();
    thread::scope(|scope| {
        let _daemon = fixture.start(scope, TEST_IDLE);
        wait_for(|| !fixture.endpoint.socket().exists());
    });
    assert_eq!(crate::client::stop(&fixture.selection), Ok("absent"));
}

#[test]
fn coordinated_client_can_drain_after_idle_deadline() {
    let fixture = Fixture::new();
    thread::scope(|scope| {
        let _client = fixture.lock_client();
        let _daemon = fixture.start(scope, TEST_IDLE);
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
    commit(root);
    fs::write(root.join("composer.json"), "{}").unwrap();
    fs::write(
        root.join("console.sh"),
        ": > started\nattempt=0\nwhile [ \"$attempt\" -lt 200 ]; do\n  [ -f finish ] && break\n  attempt=$((attempt + 1))\n  sleep .02\ndone\nexit 1\n",
    )
    .unwrap();

    thread::scope(|scope| {
        let client = fixture.lock_client();
        let _daemon = fixture.start(scope, TEST_IDLE);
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

#[test]
fn queries_count_the_files_that_changed_after_the_build() {
    let fixture = Fixture::new();
    let root = &fixture.selection.root;
    let repository = &fixture.directory;
    let write = |path: &str, text: &str| fs::write(root.join(path), text).unwrap();
    for directory in ["src", "templates"] {
        fs::create_dir(root.join(directory)).unwrap();
    }
    write(
        "composer.json",
        r#"{"autoload":{"psr-4":{"App\\":"src/"}}}"#,
    );
    write("src/A.php", "<?php namespace App; class A {}");
    write("src/Gone.php", "<?php namespace App; class Gone {}");
    write("templates/a.html.twig", "a");
    write(
        "console.sh",
        r#"case "$1 $*" in
debug:container*) echo '{"definitions":{},"aliases":{},"services":{}}' ;;
debug:event-dispatcher*) echo '{}' ;;
*) exit 1 ;;
esac
"#,
    );
    git(repository, &["init", "--quiet"]);
    git(repository, &["add", "."]);
    commit(repository);
    // These edits are in the snapshot.
    write("src/A.php", "<?php namespace App; class A { }");
    write("src/New.php", "<?php namespace App; class New_ {}");

    let run = |operation| match crate::client::execute(&fixture.selection, operation) {
        Ok(crate::client::Execution::Daemon(response, _)) => response.output,
        _ => panic!("the daemon answers"),
    };
    let query = |subject: &str| {
        run(Operation::Query {
            query: protocol::Query::References,
            subject: subject.into(),
            limit: std::num::NonZeroUsize::MIN,
            offset: 0,
            argument_filters: Vec::new(),
            diagnostics: false,
        })
    };
    let changed = || {
        let Output::Query { stdout, .. } = query(r"App\A") else {
            panic!("the class is known")
        };
        let answer: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        answer
            .get("changed_files")
            .map(|count| count.as_u64().unwrap())
    };
    let failure = || match query(r"App\Added") {
        Output::Failed(error) => error,
        _ => panic!("the class is unknown"),
    };

    thread::scope(|scope| {
        let _daemon = fixture.start(scope, IDLE_TIMEOUT);
        assert_eq!(changed(), None, "edits from before the build");
        assert_eq!(failure(), "unknown subject");
        git(repository, &["add", "."]);
        assert_eq!(changed(), None, "staging alone");
        write("notes.md", "text");
        fs::write(repository.join("outside.php"), "<?php").unwrap();
        assert_eq!(changed(), None, "files that no build reads");

        write("src/Added.php", "<?php namespace App; class Added {}");
        assert_eq!(changed(), Some(1), "a new file");
        assert_eq!(
            failure(),
            "unknown subject. 1 file changed after the snapshot, run symgraph rebuild or symgraph \
             analyze to include them"
        );
        write("templates/a.html.twig", "edited");
        assert_eq!(changed(), Some(2), "an edited file");
        git(repository, &["add", "."]);
        assert_eq!(changed(), Some(2), "a staged edit");
        fs::remove_file(root.join("src/Gone.php")).unwrap();
        assert_eq!(changed(), Some(3), "a deleted file");
        git(
            repository,
            &["checkout", "--quiet", "HEAD", "website/src/A.php"],
        );
        assert_eq!(
            changed(),
            Some(4),
            "an edit from before the build that is gone"
        );

        write("src/Local.php", "<?php namespace App; class Local {}");
        assert!(matches!(run(Operation::Rebuild), Output::Rebuilt));
        assert_eq!(changed(), None, "a new snapshot");
        assert!(matches!(query(r"App\Added"), Output::Query { .. }));
        fs::write(repository.join(".git/info/exclude"), "Local.php\n").unwrap();
        assert_eq!(changed(), None, "a file that Git now ignores");
        write("src/Local.php", "<?php namespace App; class Edited {}");
        assert_eq!(changed(), Some(1), "an edit of a file that Git now ignores");
        assert_eq!(crate::client::stop(&fixture.selection), Ok("stopped"));
    });
}
