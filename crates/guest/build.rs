//! Generates the adapter's tables, out records and exports from the plugin ABI.

use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("guest.rs");
    let code = soulshale_wasm_gen::model::Model::build()
        .and_then(|model| soulshale_wasm_gen::guest::generate(&model));
    match code {
        Ok(code) => {
            if let Err(e) = std::fs::write(&out, code) {
                println!("cargo::error={}: {e}", out.display());
            }
        }
        Err(e) => println!("cargo::error=the guest adapter: {e}"),
    }
}
