//! A plugin whose handlers do what the position of their event says: `x` writes a block with
//! that x into the event's world (the test's world then does what it stands for), `z` reads a
//! block of the world with that index, and `y` 1 cancels the event. `event` in its config is the
//! event it listens to, so a test chooses the plugin by the event it fires. The x [`TASK`] starts
//! a background task that writes the block with the x 9 into the world 3. The x [`GRANT`] grants a
//! node of its own and cancels the event when the lists of permissions with and without its own
//! grants ([`only_others_count`]) are right. The x [`HOLDS`] reads what keeps the world loaded and
//! cancels the event when `y` plugins of the answer have a name.

#![forbid(unsafe_code)]

use soulshale_plugin::abi::commands::permission_flag::WITHOUT_OWN_GRANTS;
use soulshale_plugin::prelude::*;
use soulshale_plugin::slots::Permission;
use soulshale_plugin::{HeldChunks, raw, scheduler};
// Only the WebAssembly plugin needs this: the plugin API inside the component.
#[cfg(target_arch = "wasm32")]
use soulshale_wasm_guest as _;

/// The x that starts the background task.
const TASK: i32 = 4;
/// The x that grants a node of its own.
const GRANT: i32 = 5;
/// The x that reads what keeps the world loaded.
const HOLDS: i32 = 6;

struct Worlds;

/// Grants the player `<its id>.use`; whether it then has that and `two.use`, and without the
/// plugin's own grants only `two.use`.
fn only_others_count() -> Result<bool> {
    let player = Player::new(Uuid::from_u128(7));
    let own = format!("{}.use", soulshale_plugin::plugin_id()?);
    raw::commands::grant(player.uuid(), &own, true, 0)?;
    let nodes = [own.as_str(), "two.use"];
    let all = player.permission_states(&nodes, 0)?;
    let others = player.permission_states(&nodes, WITHOUT_OWN_GRANTS)?;
    Ok(all == [Permission::Allow; 2] && others == [Permission::Undefined, Permission::Allow])
}

/// Does what `at` says; whether the event is cancelled.
fn act(ctx: &Ctx<'_>, world: WorldHandle, at: BlockPos) -> bool {
    let block = BlockPos { y: 0, z: 0, ..at };
    if at.x == GRANT {
        return only_others_count().unwrap_or(false);
    }
    if at.x == HOLDS {
        let named = |h: &HeldChunks| h.plugin.is_some();
        let holds = ctx.world(world).chunk_holds();
        return holds
            .is_ok_and(|h| i32::try_from(h.iter().filter(|h| named(h)).count()) == Ok(at.y));
    }
    if at.x == TASK {
        let _ = scheduler::run_on(Owner::Background, 0, |ctx| {
            let (world, at) = (
                WorldHandle {
                    index: 3,
                    generation: 1,
                },
                BlockPos { x: 9, y: 0, z: 0 },
            );
            raw::blocks::set(ctx, world, at, 1, 0)?;
            Ok(())
        });
    } else if at.x != 0 {
        let _ = raw::blocks::set(ctx, world, block, 1, 0);
    }
    if let Ok(index @ 1..) = u32::try_from(at.z) {
        let other = WorldHandle {
            index,
            generation: 1,
        };
        let _ = raw::blocks::get(ctx, other, block);
    }
    at.y == 1
}

macro_rules! listen {
    ($load:ident, $kind:ty) => {
        $load.on::<$kind>().handle(|_, ctx, e| {
            if act(ctx, e.world(), e.pos()) {
                e.set_cancelled(true);
            }
            Ok(())
        })?
    };
}

impl Plugin for Worlds {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        let config = load.config("event = \"ignite\"\n")?;
        match config.string_or("event", "ignite").as_str() {
            "burn" => listen!(load, event::BlockBurn),
            "portal" => listen!(load, event::PortalCreate),
            "fertilize" => listen!(load, event::BlockFertilize),
            _ => listen!(load, event::BlockIgnite),
        };
        Ok(Worlds)
    }
}

soulshale_plugin::export_plugin!(Worlds);
