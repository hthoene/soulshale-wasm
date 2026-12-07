//! Generates the host glue (and the tests' fake host) from the plugin ABI and passes the target triple on.

use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!(
        "cargo::rustc-env=SOULSHALE_WASM_TARGET={}",
        std::env::var("TARGET").unwrap_or_default()
    );
    let dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default());
    let model = match soulshale_wasm_gen::model::Model::build() {
        Ok(m) => m,
        Err(e) => {
            println!("cargo::error=the ABI model: {e}");
            return;
        }
    };
    // The glue of the layer, and the fake host its tests run against.
    for (file, code) in [
        ("glue.rs", soulshale_wasm_gen::host::generate(&model)),
        ("fake.rs", soulshale_wasm_gen::fake::generate(&model)),
    ] {
        let out = dir.join(file);
        match code {
            Ok(code) => {
                if let Err(e) = std::fs::write(&out, code) {
                    println!("cargo::error={}: {e}", out.display());
                }
            }
            Err(e) => println!("cargo::error={file}: {e}"),
        }
    }
}
