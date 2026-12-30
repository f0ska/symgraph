use std::fs;
use std::path::Path;

fn fingerprint(path: &Path, hash: &mut blake3::Hasher) {
    println!("cargo:rerun-if-changed={}", path.display());
    if path.is_dir() {
        let mut children = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        children.sort();
        for child in children {
            fingerprint(&child, hash);
        }
    } else {
        let name = path.as_os_str().as_encoded_bytes();
        let contents = fs::read(path).unwrap();
        hash.update(&(name.len() as u64).to_be_bytes());
        hash.update(name);
        hash.update(&(contents.len() as u64).to_be_bytes());
        hash.update(&contents);
    }
}

fn main() {
    let mut hash = blake3::Hasher::new();
    for path in ["Cargo.toml", "Cargo.lock", "build.rs", "src", "crates"] {
        fingerprint(Path::new(path), &mut hash);
    }
    fingerprint(Path::new("skills/symgraph/SKILL.md"), &mut hash);
    for variable in [
        "TARGET",
        "PROFILE",
        "RUSTC",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_FEATURE_SELF_UPDATE",
    ] {
        println!("cargo:rerun-if-env-changed={variable}");
        if let Ok(value) = std::env::var(variable) {
            hash.update(value.as_bytes());
            hash.update(&[0]);
        }
    }
    println!("cargo:rustc-env=SYMGRAPH_BUILD_ID={}", hash.finalize());
    println!(
        "cargo:rustc-env=SYMGRAPH_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
}
