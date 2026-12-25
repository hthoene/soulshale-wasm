//! A plugin that offers functions and one that calls them, for the tests of the layer. As
//! `shop` it offers, as `menu` its command `/ask <function>` calls (`/later <function>`: with a
//! later answer) and logs what came back.

#![forbid(unsafe_code)]

use soulshale_plugin::calls::{Data, PluginApi};
use soulshale_plugin::prelude::*;
use soulshale_plugin::{data, info, scheduler};
use soulshale_wasm_guest as _;

static SHOP: PluginApi = PluginApi::new("shop", (1, 0));
static TILL: PluginApi = PluginApi::new("shop:till", (1, 0));
static MENU: PluginApi = PluginApi::new("menu", (1, 0));

struct Calls {
    given: i64,
    asked: i64,
}

fn shop(load: &mut Load<Calls>) -> Result<()> {
    load.offer("shop", (1, 0))
        .open("price", |_, _, call| {
            Ok(data!({ "price": 12.5, "to": call.caller() }))
        })
        .restricted("give", |me, _, call| {
            me.given += call.get::<i64>("amount")?;
            Ok(data!({ "given": me.given }))
        })
        .open("back", |_, ctx, _| {
            let answer = MENU.call(ctx, "ping", data!({}));
            Ok(data!({ "menu": answer.map_or_else(|e| format!("{:?}", e.code()), |_| "ran".to_owned()) }))
        })
        .restricted("crash", |_, _, _| panic!("in the middle"))
        .open_later("slow", |_, _, _, answer| {
            scheduler::run_on(Owner::Global, 2, move |_| {
                answer.send(Ok(data!({ "slow": true })))
            })?;
            Ok(())
        })
        .register()?;
    load.offer("shop:till", (1, 0))
        .restricted("till", |_, _, _| Ok(data!({ "till": 7 })))
        .register()?;
    Ok(())
}

fn told(function: &str, asked: i64, answer: Result<Data>) {
    match answer {
        Ok(data) => info!("{asked} {function}: {data:?}"),
        Err(e) => info!("{asked} {function}: {:?}", e.code()),
    }
}

fn menu(load: &mut Load<Calls>) -> Result<()> {
    load.offer("menu", (1, 0))
        .open("ping", |_, _, _| Ok(data!({})))
        .register()?;
    for (name, later) in [("ask", false), ("later", true)] {
        load.command(Command::literal(name).then(
            Command::<Calls>::argument("function", ArgType::Word).executes(move |me, ctx, inv| {
                me.asked += 1;
                let asked = me.asked;
                let function = inv.string("function").unwrap_or_default().to_owned();
                let request = data!({ "amount": 5 });
                if later {
                    let name = function.clone();
                    SHOP.call_later(Owner::Global, &function, request, move |_, answer| {
                        told(&name, asked, answer);
                        Ok(())
                    })?;
                } else {
                    let api = if function == "till" { &TILL } else { &SHOP };
                    told(&function, asked, api.call(ctx, &function, request));
                }
                Ok(1)
            }),
        ))?;
    }
    Ok(())
}

impl Plugin for Calls {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        match std::fs::read_to_string("/data/mode").as_deref() {
            Ok("shop") => shop(load)?,
            _ => menu(load)?,
        }
        Ok(Calls { given: 0, asked: 0 })
    }

    fn enable(&mut self, ctx: &Ctx<'_>) -> Result<()> {
        // The menu is enabled before the shop.
        if MENU.has("ping") {
            told("ping", 0, MENU.call(ctx, "ping", data!({})));
            MENU.call_later(Owner::Global, "ping", data!({}), |_, answer| {
                told("later ping", 0, answer);
                Ok(())
            })?;
        }
        Ok(())
    }
}

soulshale_plugin::export_plugin!(Calls);
