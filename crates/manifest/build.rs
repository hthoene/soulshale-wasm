//! Generates the capability table from the plugin ABI.

use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("caps.rs");
    let model = soulshale_wasm_gen::model::Model::build()
        .and_then(|m| soulshale_wasm_gen::caps::check(&m).map(|()| m));
    match model {
        Ok(model) => {
            if let Err(e) = std::fs::write(&out, soulshale_wasm_gen::caps::table(&model)) {
                println!("cargo::error={}: {e}", out.display());
            }
        }
        Err(e) => println!("cargo::error=the capability table: {e}"),
    }
}
