use std::{env, fs, path::PathBuf};

fn main() {
    let bytes = mago_prelude::Prelude::build()
        .encode()
        .expect("encode Mago prelude");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    fs::write(output.join("prelude.bin"), bytes).expect("write Mago prelude");
}
