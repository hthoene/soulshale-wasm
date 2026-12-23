//! A small plugin: a configurable join message and a `/hello` command that answers in the
//! player's language (`lang/<locale>.json`, translated by the server). `soulshale-wasm build`
//! makes a native plugin and a WebAssembly plugin of the same code.

#![forbid(unsafe_code)]

use soulshale_plugin::TextColor;
use soulshale_plugin::prelude::*;
// Only the WebAssembly plugin needs this: the plugin API inside the component.
#[cfg(target_arch = "wasm32")]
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
                    let reply = Component::translatable("hello.reply").args([name]);
                    inv.reply(&reply.color(TextColor::GREEN).into())?;
                    Ok(1)
                }),
        )?;
        // Permission nodes start with the plugin's id; a WebAssembly plugin needs the owner's
        // approval for any other.
        load.permission("hello.use", PermissionDefault::True)?;

        Ok(Hello { greeting })
    }
}

soulshale_plugin::export_plugin!(Hello);
