use std::process::Command;

fn read_info(flag: &str) -> Vec<u8> {
    let output = Command::new(env!("CARGO_BIN_EXE_symgraph"))
        .current_dir("/")
        .env_clear()
        .env("PATH", "")
        .arg(flag)
        .output()
        .unwrap();
    assert!(output.status.success(), "{flag}: {output:?}");
    assert!(output.stderr.is_empty());
    output.stdout
}

#[test]
fn help_and_skill_work_without_an_application_or_external_tools() {
    let help = read_info("--help");
    assert_eq!(help, read_info("-h"));
    assert!(String::from_utf8(help).unwrap().contains("--skill"));
    assert_eq!(
        read_info("--skill"),
        include_bytes!("../skills/symgraph/SKILL.md").as_slice()
    );
}
