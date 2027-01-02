//! The update functions of a `self-update` build and their absence from other builds.

use std::process::Command;

fn symgraph(arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_symgraph"));
    command.args(arguments);
    command
}

#[cfg(not(feature = "self-update"))]
#[test]
fn a_source_build_has_no_update_command() {
    let update = symgraph(&["update"]).output().unwrap();
    assert!(!update.status.success());
    assert_eq!(update, symgraph(&["unknown"]).output().unwrap());
    let help = symgraph(&["--help"]).output().unwrap();
    assert!(!String::from_utf8(help.stdout).unwrap().contains("update"));
}

#[cfg(feature = "self-update")]
mod release_build {
    use std::fs::{self, File};
    use std::io::{BufRead, BufReader, ErrorKind};
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use serde_json::{Value, json};

    const CHECK: &str = "--internal-update-check";
    const NOTICE: &str = "symgraph 99.0.0 is available, run symgraph update to install it\n";
    const MISSING: &str = "application root unavailable\n";

    /// A state directory and an HTTPS proxy that shows every request and answers none.
    struct Sandbox {
        directory: PathBuf,
        proxy: TcpListener,
    }

    impl Sandbox {
        fn new(name: &str) -> Self {
            let directory = Path::new(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("update-{name}-{}", std::process::id()));
            fs::create_dir_all(directory.join("symgraph")).unwrap();
            let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
            proxy.set_nonblocking(true).unwrap();
            Self { directory, proxy }
        }

        fn command(&self, arguments: &[&str]) -> Command {
            let mut command = super::symgraph(arguments);
            command
                .env_clear()
                .env("XDG_STATE_HOME", &self.directory)
                .env(
                    "HTTPS_PROXY",
                    format!("http://{}", self.proxy.local_addr().unwrap()),
                );
            command
        }

        fn run(&self, arguments: &[&str]) -> Output {
            self.command(arguments).output().unwrap()
        }

        /// Launches a valid command that fails at once, and returns its stderr.
        fn launch(&self) -> String {
            let output = self.run(&["analyze", "--project", "/nonexistent"]);
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty());
            String::from_utf8(output.stderr).unwrap()
        }

        fn requested(&self) -> bool {
            match self.proxy.accept() {
                Ok(_) => true,
                Err(error) if error.kind() == ErrorKind::WouldBlock => false,
                Err(error) => panic!("{error}"),
            }
        }

        /// Waits for a request and leaves it unanswered while the stream lives.
        fn request(&self) -> TcpStream {
            let start = Instant::now();
            loop {
                match self.proxy.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let mut line = String::new();
                        BufReader::new(&stream).read_line(&mut line).unwrap();
                        assert_eq!(line, "CONNECT github.com:443 HTTP/1.1\r\n");
                        return stream;
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                    Err(error) => panic!("{error}"),
                }
                assert!(start.elapsed() < Duration::from_secs(10), "no request");
                thread::sleep(Duration::from_millis(10));
            }
        }

        fn state(&self, name: &str) -> PathBuf {
            self.directory.join("symgraph").join(name)
        }

        fn record(&self) -> Value {
            serde_json::from_slice(&fs::read(self.state("update.json")).unwrap()).unwrap()
        }

        fn write_record(&self, attempted_at: u64) {
            self.write_release(attempted_at, "99.0.0");
        }

        fn write_release(&self, attempted_at: u64, version: &str) {
            let latest: Vec<u64> = version
                .split('.')
                .map(|part| part.parse().unwrap())
                .collect();
            let record = json!({ "attempted_at": attempted_at, "latest": latest });
            fs::write(self.state("update.json"), record.to_string()).unwrap();
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    #[test]
    fn launches_share_one_daily_check_and_never_wait_for_it() {
        let sandbox = Sandbox::new("daily");
        let started = now();
        sandbox.write_record(started - 24 * 60 * 60);
        let expected = format!("{NOTICE}{MISSING}");
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| assert_eq!(sandbox.launch(), expected));
            }
        });
        // All launches have finished while the request is still unanswered.
        let request = sandbox.request();
        let attempted = sandbox.record();
        assert!(attempted["attempted_at"].as_u64().unwrap() >= started);
        assert!(sandbox.run(&[CHECK]).status.success());
        drop(request);
        File::open(sandbox.state("update.lock"))
            .unwrap()
            .lock()
            .unwrap();
        // The failed request counts and keeps the known release.
        assert_eq!(sandbox.record(), attempted);
        assert_eq!(attempted["latest"], json!([99, 0, 0]));
        assert_eq!(sandbox.launch(), expected);
        assert!(sandbox.run(&[CHECK]).status.success());
        assert!(!sandbox.requested());
    }

    #[test]
    fn an_unusable_record_makes_a_check_due() {
        let sandbox = Sandbox::new("unusable");
        let check = |case: &str| {
            let output = thread::scope(|scope| {
                let check = scope.spawn(|| sandbox.run(&[CHECK]));
                drop(sandbox.request());
                check.join().unwrap()
            });
            assert!(output.status.success(), "{case}");
            assert!(output.stderr.is_empty(), "{case}");
        };
        check("missing");
        fs::write(sandbox.state("update.json"), "{").unwrap();
        check("unreadable");
        sandbox.write_record(now() + 60 * 60);
        check("future");

        // An attempt that cannot be stored sends no request.
        fs::remove_file(sandbox.state("update.json")).unwrap();
        fs::create_dir(sandbox.state("update.json")).unwrap();
        assert_eq!(sandbox.launch(), MISSING);
        assert!(sandbox.run(&[CHECK]).stderr.is_empty());
        assert!(!sandbox.requested());
    }

    #[test]
    fn only_a_newer_release_is_named_and_the_report_stays_the_same() {
        let sandbox = Sandbox::new("notice");
        sandbox.write_release(now(), env!("CARGO_PKG_VERSION"));
        assert_eq!(sandbox.launch(), MISSING);
        sandbox.write_record(now());

        let project = sandbox.directory.join("project");
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(
            project.join("composer.json"),
            r#"{"autoload":{"psr-4":{"App\\":"src/"}}}"#,
        )
        .unwrap();
        let console = project.join("console");
        fs::write(
            &console,
            r#"#!/bin/sh
case "$1" in
    debug:container) echo '{"definitions":{},"aliases":{},"services":{}}' ;;
    *) echo '{}' ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&console, fs::Permissions::from_mode(0o700)).unwrap();
        let analyze = |disabled: &str| {
            let output = sandbox
                .command(&["analyze", "--json", "--console", "./console", "--project"])
                .arg(&project)
                .env("SYMGRAPH_NO_UPDATE_CHECK", disabled)
                // Without the tree of the checkout, the command starts no daemon.
                .env("GIT_CEILING_DIRECTORIES", &sandbox.directory)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            output
        };
        let (silent, noticed) = (analyze("1"), analyze(""));
        assert!(silent.stderr.is_empty());
        assert_eq!(noticed.stderr, NOTICE.as_bytes());
        let mut silent: Value = serde_json::from_slice(&silent.stdout).unwrap();
        let mut noticed: Value = serde_json::from_slice(&noticed.stdout).unwrap();
        let run_id = |report: &mut Value| {
            report
                .as_object_mut()
                .unwrap()
                .remove("run_id")
                .unwrap()
                .as_u64()
                .unwrap()
        };
        assert!(run_id(&mut noticed) > run_id(&mut silent));
        assert_eq!(noticed, silent);
    }

    #[test]
    fn the_state_directory_defaults_to_the_home_directory() {
        let sandbox = Sandbox::new("home");
        sandbox.write_record(now());
        let state = sandbox.directory.join(".local/state");
        fs::create_dir_all(&state).unwrap();
        fs::rename(sandbox.directory.join("symgraph"), state.join("symgraph")).unwrap();
        let output = sandbox
            .command(&["analyze", "--project", "/nonexistent"])
            .env_remove("XDG_STATE_HOME")
            .env("HOME", &sandbox.directory)
            .output()
            .unwrap();
        assert_eq!(output.stderr, format!("{NOTICE}{MISSING}").as_bytes());
    }

    #[test]
    fn only_a_launched_command_without_the_opt_out_checks() {
        let sandbox = Sandbox::new("silent");
        sandbox.write_record(0);
        for arguments in [
            &["--help"][..],
            &["analyze", "--help"],
            &["update", "--help"],
            &["--skill"],
            &["--version"],
        ] {
            let output = sandbox.run(arguments);
            assert!(output.status.success(), "{arguments:?}");
            assert!(output.stderr.is_empty(), "{arguments:?}");
        }
        for (arguments, error) in [
            (&["analyze", "--unknown"][..], "unknown option\n"),
            (
                &["update", "--diagnostics"],
                "update accepts only --check\n",
            ),
            (
                &["update", "--check", "0.1.0"],
                "update accepts only --check\n",
            ),
        ] {
            let output = sandbox.run(arguments);
            assert_eq!(output.status.code(), Some(1), "{arguments:?}");
            assert_eq!(output.stderr, error.as_bytes(), "{arguments:?}");
        }
        let output = sandbox
            .command(&["analyze", "--project", "/nonexistent"])
            .env("SYMGRAPH_NO_UPDATE_CHECK", "1")
            .output()
            .unwrap();
        assert_eq!(output.stderr, MISSING.as_bytes());
        // No check process has run: it would have created its lock first.
        thread::sleep(Duration::from_millis(200));
        assert!(!sandbox.state("update.lock").exists());
        assert!(!sandbox.requested());
    }

    #[test]
    fn a_failed_update_or_requested_check_reports_the_reason() {
        let sandbox = Sandbox::new("failed");
        // The daily check is not due, and neither command depends on it.
        sandbox.write_record(now());
        let record = sandbox.record();
        for arguments in [&["update"][..], &["update", "--check"]] {
            let output = thread::scope(|scope| {
                let update = scope.spawn(|| {
                    sandbox
                        .command(arguments)
                        .env("SYMGRAPH_NO_UPDATE_CHECK", "1")
                        .output()
                        .unwrap()
                });
                drop(sandbox.request());
                update.join().unwrap()
            });
            assert_eq!(output.status.code(), Some(1), "{arguments:?}");
            assert!(output.stdout.is_empty(), "{arguments:?}");
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(
                error.starts_with("cannot find the latest release: "),
                "{error}"
            );
            assert_eq!(error.lines().count(), 1);
        }
        assert_eq!(sandbox.record(), record);
    }
}
