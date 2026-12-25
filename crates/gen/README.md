# soulshale-wasm-gen

The generator of the WebAssembly plugin layer of [Soulshale](https://github.com/hthoene/soulshale), a
Minecraft Java server. From the definition of the plugin ABI
([`soulshale-abi`](https://crates.io/crates/soulshale-abi)) it writes the WIT packages, the glue of the
layer and the guest adapter.

**You write a plugin?** Then you do not need this crate yourself. It is here because
[`soulshale-wasm-guest`](https://crates.io/crates/soulshale-wasm-guest) uses it while it is built.
Start with [WebAssembly plugins](https://github.com/hthoene/soulshale-wasm/blob/main/docs/wasm-plugins.md#for-plugin-authors).

Licence: Apache 2.0.
