//! The generators of the Soulshale WebAssembly plugin layer. From the plugin ABI's definition
//! they write the WIT packages guests build against ([`wit`]), the host glue the layer links
//! guests with ([`host`]) and the guest adapter that emulates the native C tables inside a
//! guest ([`guest`]), and the fake host of the layer's tests ([`fake`]); event records with strings, bytes or lists
//! travel packed ([`packed`]), and fields the ABI adds to a released record have functions of
//! their own ([`later`]). All of them come from one [`model::Model`], so they cannot disagree.
//! The SDKs of other languages get what their binding generators cannot know ([`sdk`], [`go`],
//! [`csharp`], [`java`]).

pub mod backlog;
pub mod caps;
pub mod csharp;
pub mod fake;
pub mod go;
pub mod guest;
pub mod host;
pub mod java;
pub mod java_abi;
pub mod later;
pub mod model;
pub mod names;
pub mod packed;
pub mod released;
pub mod rust;
pub mod sdk;
pub mod wit;

/// Parses and resolves the WIT folder `dir` as `wit-bindgen` and `wasm-tools` will.
///
/// # Errors
/// A WIT error, with its place.
pub fn validate(dir: &std::path::Path) -> Result<(), String> {
    let mut resolve = wit_parser::Resolve::default();
    resolve
        .push_dir(dir)
        .map(|_| ())
        .map_err(|e| format!("{e:?}"))
}
