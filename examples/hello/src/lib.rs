//! The smallest useful plugin as a WebAssembly component: a configurable join message and a
//! `/hello` command. The code is the same as for a native plugin; the guest adapter makes it a
//! component (`cargo build --target wasm32-wasip2`, then `soulshale-wasm pack`).

use soulshale_plugin::prelude::*;
// The guest adapter: the host side of the plugin ABI inside the component.
use soulshale_wasm_guest as _;

struct Hello {
    greeting: String,
}

impl Plugin for Hello {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        let config = load.config(include_str!("../config.toml"))?;
        let greeting = config.string_or("greeting", "Welcome, {name}!");

        load.on::<event::PlayerJoin>().handle(|this, _ctx, e| {
            let text = this.greeting.replace("{name}", e.name());
            Player::new(e.player()).send(Text::mini(&text))
        })?;

        load.command(
            Command::literal("hello")
                .requires("hello.use")
                .executes(|_, _ctx, inv| {
                    let name = inv.player()?.name()?;
                    inv.reply(&text!("<green>Hello, {name}!"))?;
                    Ok(1)
                }),
        )?;
        load.permission("hello.use", PermissionDefault::True)?;

        Ok(Hello { greeting })
    }
}

soulshale_plugin::export_plugin!(Hello);
