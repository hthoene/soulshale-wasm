//! A plugin as an earlier release of the layer built it, for `crates/host/tests/released.rs`:
//! `built-with-0.1.1.wasm` is this file as `examples/hello/src/lib.rs` of the tag v0.1.1, packed
//! with the id `released`. Not part of the workspace and never built again: it shows that a
//! plugin somebody installed once still runs.

use std::io::Write as _;

use soulshale_plugin::prelude::*;
use soulshale_wasm_guest as _;

fn report(line: &str) {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/data/result.txt")
        .unwrap();
    let _ = writeln!(f, "{line}");
}

struct Released;

impl Plugin for Released {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        report("load");
        load.on::<event::PlayerJoin>().handle(|_, _, e| {
            report(&format!("join {}", e.name()));
            Ok(())
        })?;
        load.on::<event::PlayerLogin>().handle(|_, _, e| {
            report(&format!("login {} {}", e.name(), e.hostname()));
            e.set_message(&Text::plain("later"));
            Ok(())
        })?;
        load.on::<event::PlayerChat>().handle(|_, _, e| {
            report(&format!("chat {} {}", e.name(), e.text()));
            Ok(())
        })?;
        load.on::<event::ServerCommand>().handle(|_, _, e| {
            report(&format!("console {}", e.command()));
            e.cancel();
            Ok(())
        })?;
        load.on::<event::SignChange>().handle(|_, _, e| {
            report(&format!("sign {:?}", e.pos()));
            e.set_lines(&Text::json("[\"a\",\"\",\"\",\"\"]"));
            Ok(())
        })?;
        Ok(Released)
    }
}

soulshale_plugin::export_plugin!(Released);
