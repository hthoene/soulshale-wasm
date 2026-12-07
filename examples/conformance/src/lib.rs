//! The plugin host's conformance plugin, unchanged, as a WebAssembly component: it calls every
//! function of every interface, so running it in the layer covers the whole generated glue.

use soulshale_v2_conformance as _;
use soulshale_wasm_guest as _;
