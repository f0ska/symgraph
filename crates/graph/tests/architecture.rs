use std::collections::BTreeSet;
use std::process::Command;

use serde_json::Value;

#[test]
fn workspace_dependencies_point_inward() {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--offline", "--format-version=1"])
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .output()
        .expect("run cargo metadata");
    assert!(output.status.success(), "cargo metadata failed");
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let packages = metadata["packages"].as_array().unwrap();
    assert_eq!(packages.len(), 5);

    for package in packages {
        let name = package["name"].as_str().unwrap();
        let dependencies = package["dependencies"].as_array().unwrap();
        let local: BTreeSet<_> = dependencies
            .iter()
            .filter(|dependency| dependency["source"].is_null())
            .map(|dependency| dependency["name"].as_str().unwrap())
            .collect();
        let allowed: &[&str] = match name {
            "symgraph" => &[
                "symgraph-graph",
                "symgraph-php",
                "symgraph-console",
                "symgraph-twig",
            ],
            "symgraph-console" | "symgraph-php" | "symgraph-twig" => &["symgraph-graph"],
            "symgraph-graph" => &[],
            _ => panic!("unexpected workspace member {name}"),
        };
        assert_eq!(local, allowed.iter().copied().collect(), "{name}");
        if name == "symgraph" {
            assert!(
                package["features"]["default"].is_null(),
                "a source build has no update functions"
            );
            let external: BTreeSet<_> = dependencies
                .iter()
                .filter(|dependency| !dependency["source"].is_null())
                .map(|dependency| {
                    (
                        dependency["name"].as_str().unwrap(),
                        dependency["kind"].as_str(),
                        dependency["optional"].as_bool().unwrap(),
                    )
                })
                .collect();
            assert_eq!(
                external,
                BTreeSet::from([
                    ("blake3", None, false),
                    ("blake3", Some("build"), false),
                    ("libc", None, false),
                    ("serde", None, false),
                    ("serde_json", None, false),
                    ("sha2", None, true),
                    ("shlex", None, false),
                    ("ureq", None, true),
                ]),
            );
        }
        for dependency in dependencies {
            let dependency_name = dependency["name"].as_str().unwrap();
            let allowed_external = match name {
                "symgraph" => true,
                "symgraph-php" => {
                    dependency_name.starts_with("mago-") || dependency_name == "serde_json"
                }
                "symgraph-twig" => matches!(
                    dependency_name,
                    "serde"
                        | "serde_json"
                        | "mago-database"
                        | "mago-syntax-core"
                        | "mago-twig-syntax"
                ),
                _ => matches!(dependency_name, "serde" | "serde_json"),
            };
            assert!(
                dependency["source"].is_null() || allowed_external,
                "{name} may not depend on {dependency_name}"
            );
        }
    }
}
