//! Values and attribute modifiers without a namespace belong to the guest also in its `enable`, a
//! callback of the layer, where they had the layer's name before; what was stored then is not lost
//! and does not come back once it is removed.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{child, global, host, install, run_until, wasm_command};
use soulshale_abi::data_type::BYTE;
use soulshale_abi::hosting::child_state;

/// The number of `/wasm reload`.
const WASM_RELOAD: u32 = 4;
const ALEX: &str = "entity 7";
const CHEST: &str = "block 0 1 2 3";

/// The values with a namespace of `who`, without the marks of the layer.
fn kept(who: &str) -> Vec<(String, u8)> {
    let name = format!("{who}:");
    let host = host();
    let of = host.kept.iter().filter_map(|((holder, key), (_, bytes))| {
        let key = key.strip_prefix(&name)?;
        let short = if holder == CHEST { "chest " } else { "" };
        (!key.starts_with("moved/")).then(|| (format!("{short}{key}"), bytes[0]))
    });
    of.collect()
}

#[test]
fn what_a_guest_stores_has_its_own_name_and_the_old_values_stay() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("stored");
    for id in ["first", "second"] {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), "stored").unwrap();
        install(&dir, &wasm, id, &[], |_| {});
    }
    let old = [("old", 1), ("both", 2), ("gone", 3), ("later", 4)];
    {
        let mut host = host();
        // A server that lets nobody speak for a child: the layer names them itself.
        host.lack = Some(("soulshale.hosting", 8));
        let mut keep = |holder: &str, key: String, value| {
            host.kept
                .insert((holder.to_owned(), key), (BYTE, vec![value]));
        };
        for (key, value) in old {
            keep(ALEX, format!("wasm:{key}"), value);
        }
        keep(ALEX, "first:both".to_owned(), 6);
        keep(ALEX, "first:new".to_owned(), 7);
        keep(CHEST, "wasm:old".to_owned(), 8);
        for (id, amount) in [("wasm:fast", 1.0), ("wasm:slow", 1.0)] {
            host.modifiers.push((id.to_owned(), amount));
        }
    }
    common::start();
    common::run_tasks(global());
    let said = |id: &str| {
        let mut said = common::results(&dir, id);
        said.retain(|line| line.contains('='));
        said
    };
    let first = [
        "enable old=1 both=6 new=7 gone=3 later=4 chest=8",
        "task old=1 both=6 new=7 gone=0 later=5 chest=8",
    ];
    let second = [
        "enable old=1 both=2 new=0 gone=3 later=4 chest=8",
        "task old=1 both=2 new=0 gone=0 later=5 chest=8",
    ];
    assert_eq!(said("first"), first);
    assert_eq!(said("second"), second);
    let modifiers = [
        ("first:fast".to_owned(), 2.0),
        ("second:fast".to_owned(), 2.0),
    ];
    assert_eq!(host().modifiers, modifiers);

    // What a task removed does not come back from under the old name.
    let before = child("first").unwrap().id;
    assert_eq!(wasm_command(WASM_RELOAD, &[("plugin", "first")]), 1);
    run_until(|| child("first").is_some_and(|c| c.id != before && c.state == child_state::ENABLED));
    common::run_tasks(global());
    let again = "enable old=0 both=6 new=7 gone=0 later=0 chest=0";
    assert_eq!(said("first")[2], again);
    assert_eq!(host().modifiers, modifiers);
    let left = |who: &str| {
        let mut left = kept(who);
        left.sort();
        left
    };
    let value = |(key, value): (&str, u8)| (key.to_owned(), value);
    assert_eq!(left("first"), [("both", 6), ("new", 7)].map(value));
    let mut old = [
        ("both", 2),
        ("chest old", 8),
        ("gone", 3),
        ("later", 4),
        ("old", 1),
    ]
    .map(value);
    old.sort();
    assert_eq!(left("wasm"), old, "the old values stay");
    common::stop();
}
