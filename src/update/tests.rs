use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread;

use super::check::{Record, refresh};
use super::release::{Releases, Version};
use super::{compare, install_newer};

const ASSET: &str = concat!("symgraph-", env!("SYMGRAPH_TARGET"));

/// Serves fixed answers. Any other path is a 404.
fn releases(latest: &str, files: &[(String, &str)]) -> Releases {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let repository = format!("http://{}/owner/symgraph", listener.local_addr().unwrap());
    let mut answers = HashMap::from([(
        "/owner/symgraph/releases/latest".to_owned(),
        format!(
            "HTTP/1.1 302 Found\r\nLocation: {repository}/releases{latest}\r\nContent-Length: 0\r\n"
        ),
    )]);
    for (file, body) in files {
        answers.insert(
            format!("/owner/symgraph/releases/download/{file}"),
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
    }
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let request = lines.next().unwrap().unwrap();
            while !lines.next().unwrap().unwrap().is_empty() {}
            let answer = answers
                .get(request.split(' ').nth(1).unwrap())
                .map_or("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n", |text| {
                    text
                });
            let answer = if answer.contains("\r\n\r\n") {
                answer.replacen("\r\n", "\r\nConnection: close\r\n", 1)
            } else {
                format!("{answer}Connection: close\r\n\r\n")
            };
            stream.write_all(answer.as_bytes()).unwrap();
        }
    });
    Releases::local(repository)
}

/// A fresh directory on the filesystem of the test executable, so that it can hold hard links to it.
fn directory(name: &str) -> PathBuf {
    let path = env::current_exe().unwrap().with_file_name(format!(
        "symgraph-update-test-{name}-{}",
        std::process::id()
    ));
    fs::create_dir(&path).unwrap();
    path
}

fn entries(directory: &Path) -> usize {
    fs::read_dir(directory).unwrap().count()
}

#[test]
fn a_working_newer_release_replaces_only_the_running_executable() {
    let running: Version = "1.9.0".parse().unwrap();
    // Larger than the 10 MiB that `ureq` reads by default. The digests come from `sha256sum`.
    let script = |status: u8| format!("#!/bin/sh\nexit {status}\n{}", "x".repeat(11 << 20));
    let build = script(0);
    let checksum =
        format!("978c6a900fff70b0f8a808eb8386acf4bca5754959fc903a4f24b98fdfdbf4de  {ASSET}\n");
    let broken = script(1);
    let broken_checksum = "5325c802bf70f75fd45e62f9a3d828bb175a892a122c45507813904dd6032d7c";
    let publish = |version: &str, build: &str, checksum: &str| {
        releases(
            &format!("/tag/v{version}"),
            &[
                (format!("v{version}/{ASSET}"), build),
                (format!("v{version}/{ASSET}.sha256"), checksum),
            ],
        )
    };
    let published = |version: &str, checksum: &str| publish(version, &build, checksum);
    let directory = directory("install");
    let installed = directory.join("symgraph");
    let original = env::current_exe().unwrap();
    // The hard link is the running executable for `verify_executable`.
    fs::hard_link(&original, &installed).unwrap();
    let size = fs::metadata(&original).unwrap().len();
    let mode = fs::metadata(&original).unwrap().permissions().mode();

    for (case, releases) in [
        ("no release", releases("", &[])),
        ("same version", published("1.9.0", &checksum)),
        ("older version", published("1.8.10", &checksum)),
    ] {
        let result = install_newer(&releases, &installed, running);
        assert_eq!(result, Ok(None), "{case}");
    }
    for (case, releases) in [
        ("not a version", releases("/tag/nightly", &[])),
        ("no assets", releases("/tag/v1.10.0", &[])),
        ("wrong checksum", published("1.10.0", &"0".repeat(64))),
        ("empty checksum", published("1.10.0", "")),
    ] {
        let result = install_newer(&releases, &installed, running);
        assert!(result.is_err(), "{case}: {result:?}");
    }
    assert_eq!(
        install_newer(
            &publish("1.10.0", &broken, broken_checksum),
            &installed,
            running
        ),
        Err("symgraph 1.10.0 does not run on this system".into())
    );
    let newer = published("1.10.0", &checksum);
    let other = directory.join("other");
    fs::write(&other, "installed meanwhile").unwrap();
    fs::set_permissions(&other, fs::Permissions::from_mode(mode)).unwrap();
    assert_eq!(
        install_newer(&newer, &other, running),
        Err("installed executable changed".into())
    );
    assert_eq!(fs::read(&other).unwrap(), b"installed meanwhile");
    assert_eq!(fs::metadata(&installed).unwrap().len(), size);
    assert_eq!(entries(&directory), 2);

    assert_eq!(
        install_newer(&newer, &installed, running),
        Ok("1.10.0".parse().ok())
    );
    assert!(fs::read(&installed).unwrap() == build.as_bytes());
    let updated = fs::metadata(&installed).unwrap().permissions().mode();
    assert_eq!(updated, mode);
    assert_eq!(entries(&directory), 2);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_check_records_the_latest_release() {
    let directory = directory("check");
    let state = directory.join("state/symgraph");
    refresh(&state, &releases("/tag/v1.10.0", &[])).unwrap();
    assert_eq!(Record::read(&state).latest, "1.10.0".parse().ok());
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_requested_check_names_only_a_newer_release() {
    let running: Version = "1.9.0".parse().unwrap();
    for (latest, answer) in [
        ("", "symgraph 1.9.0 is up to date"),
        ("/tag/v1.9.0", "symgraph 1.9.0 is up to date"),
        ("/tag/v1.8.10", "symgraph 1.9.0 is up to date"),
        (
            "/tag/v1.10.0",
            "symgraph 1.10.0 is available, run symgraph update to install it",
        ),
    ] {
        let result = compare(&releases(latest, &[]), running);
        assert_eq!(result.as_deref(), Ok(answer), "{latest}");
    }
}
