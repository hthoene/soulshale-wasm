# soulshale-wasm-guest

Makes a WebAssembly plugin of a [Soulshale](https://github.com/hthoene/soulshale) plugin written with the
Rust SDK ([`soulshale-plugin`](https://crates.io/crates/soulshale-plugin)). The plugin's code stays the
same: this crate offers the interfaces of the server inside the WebAssembly component.

The tool `soulshale-wasm` creates a project that builds both kinds of plugin:

```sh
cargo install --locked --git https://github.com/hthoene/soulshale-wasm --tag v0.1.10 soulshale-wasm-pack
soulshale-wasm new my-plugin
```

In a plugin you already have, put the lines `soulshale-wasm versions` prints into `Cargo.toml`, and this
into `src/lib.rs`:

```rust
#[cfg(target_arch = "wasm32")]
use soulshale_wasm_guest as _;
```

The versions of the SDK and of this crate belong together: always change both, with the lines the tool
prints. More in
[WebAssembly plugins](https://github.com/hthoene/soulshale-wasm/blob/main/docs/wasm-plugins.md#for-plugin-authors).

Licence: Apache 2.0.
