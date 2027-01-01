use std::process::Command;

fn read_info(arguments: &[&str]) -> Vec<u8> {
    let output = Command::new(env!("CARGO_BIN_EXE_symgraph"))
        .current_dir("/")
        .env_clear()
        .env("PATH", "")
        .args(arguments)
        .output()
        .unwrap();
    assert!(output.status.success(), "{arguments:?}: {output:?}");
    assert!(output.stderr.is_empty());
    output.stdout
}

#[test]
fn help_and_skill_work_without_an_application_or_external_tools() {
    let help = read_info(&["--help"]);
    assert_eq!(help, read_info(&["-h"]));
    assert!(String::from_utf8(help).unwrap().contains("--skill"));
    assert_eq!(
        read_info(&["--skill"]),
        include_bytes!("../skills/symgraph/SKILL.md").as_slice()
    );
}

#[test]
fn the_version_names_the_mago_that_is_built_in() {
    let lock = include_str!("../Cargo.lock");
    let (_, package) = lock
        .split_once("name = \"mago-analyzer\"\nversion = \"")
        .unwrap();
    let (mago, _) = package.split_once('"').unwrap();
    let expected = format!("symgraph {} (Mago {mago})\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(read_info(&["--version"]), expected.as_bytes());
}

/// The name of an option and its default as the help states it, or an empty string.
type OptionDefault = (&'static str, &'static str);

#[test]
fn every_command_explains_its_arguments_and_options() {
    const SUBJECT: &str = "  <subject> ";
    const NONE: &str = "Arguments: none\n";
    const PAGE: [OptionDefault; 3] = [
        ("--limit", "(default 50)"),
        ("--offset", "(default 0)"),
        ("--standalone", ""),
    ];
    const PHP: OptionDefault = ("--php-version", "(default the newest that Mago knows)");
    let commands: &[(&[&str], &str, &[OptionDefault])] = &[
        (
            &["usages"],
            SUBJECT,
            &[("--arg", ""), PAGE[0], PAGE[1], PAGE[2]],
        ),
        (&["dependencies"], SUBJECT, &PAGE),
        (&["analyze"], NONE, &[PHP]),
        (&["rebuild"], NONE, &[]),
        (&["daemon", "stop"], NONE, &[]),
    ];
    for (command, arguments, options) in commands {
        let help = read_info(&[*command, &["--help"]].concat());
        assert_eq!(help, read_info(&[*command, &["-h"]].concat()));
        let help = String::from_utf8(help).unwrap();
        let usage = format!("Usage: symgraph {}", command.join(" "));
        assert!(help.starts_with(&usage), "{help}");
        assert!(help.contains(arguments), "{help}");
        assert!(help.contains("exit status"), "{help}");
        let listed: Vec<_> = help
            .lines()
            .map(str::trim_start)
            .filter(|line| line.starts_with("--"))
            .map(|line| {
                let default = line.find("(default").map_or("", |start| &line[start..]);
                (line.split(' ').next().unwrap(), default)
            })
            .collect();
        let mut expected = options.to_vec();
        expected.extend([
            ("--project", "(default current directory)"),
            ("--console", "(default \"php bin/console\")"),
            ("--no-config", ""),
            ("--save-config", ""),
            ("--json", ""),
            ("--diagnostics", ""),
        ]);
        assert_eq!(listed, expected, "{command:?}");
    }
}

#[test]
fn help_wins_over_the_other_arguments() {
    let usages = read_info(&["usages", "--help"]);
    for arguments in [
        &["usages", "App\\Service::run", "--limit", "-h"][..],
        &["--project", "/nonexistent", "usages", "--unknown", "--help"],
        &["--help", "usages"],
    ] {
        assert_eq!(usages, read_info(arguments), "{arguments:?}");
    }
}

#[cfg(feature = "self-update")]
#[test]
fn update_help_explains_its_only_option() {
    let help = read_info(&["update", "--help"]);
    assert_eq!(help, read_info(&["update", "-h"]));
    let help = String::from_utf8(help).unwrap();
    assert!(
        help.starts_with("Usage: symgraph update [--check]\n"),
        "{help}"
    );
    assert!(
        help.contains("Arguments: none\n\nOptions\n  --check "),
        "{help}"
    );
    assert!(help.contains("exit status"), "{help}");
}
