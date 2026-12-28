//! What a guest says for itself about a player, as whether it is pushed: the server keeps it by
//! plugin, so it must hear it from the guest and not from the layer.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::switches::{DISABLE, ask_ticket};
use common::{child, global, host, install, run_until, wasm_command};
use soulshale_abi::entities::prop::{PUSHED_ON_CLIENT, PUSHED_ON_SERVER};
use soulshale_abi::hosting::child_state;

/// The number of `/wasm reload`.
const WASM_RELOAD: u32 = 4;

fn runs(id: &str) -> bool {
    child(id).is_some_and(|c| !c.removed && c.state == child_state::ENABLED)
}

/// Two guests say in their `enable`, a callback of the layer, that a player is not pushed: each say
/// is the guest's own, a task of the guest takes back only that, and it ends with the guest.
#[test]
fn what_a_guest_says_is_its_own_and_ends_with_it() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("says");
    for id in ["first", "second"] {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), "says").unwrap();
        install(&dir, &wasm, id, &[], |_| {});
    }
    common::start();
    let id = |name: &str| child(name).unwrap().id;
    let both = |id| [(id, PUSHED_ON_SERVER), (id, PUSHED_ON_CLIENT)];
    let (first, second) = (id("first"), id("second"));
    assert_eq!(host().unpushed, [both(first), both(second)].concat());
    common::run_tasks(global());
    let left = [(first, PUSHED_ON_SERVER), (second, PUSHED_ON_SERVER)];
    assert_eq!(host().unpushed, left);
    let said = [
        "load says",
        "enable says",
        "said (true, true) (false, false)",
        "took back (false, true)",
    ];
    assert_eq!(common::results(&dir, "first"), said);
    assert_eq!(common::results(&dir, "second"), said);

    host().off.push("first".to_owned());
    ask_ticket(DISABLE, "first", 1);
    run_until(|| !runs("first"));
    assert_eq!(host().unpushed, [(second, PUSHED_ON_SERVER)]);
    // The next build of the other one says it again, for itself.
    assert_eq!(wasm_command(WASM_RELOAD, &[("plugin", "second")]), 1);
    run_until(|| id("second") != second && runs("second"));
    let second = id("second");
    assert!(host().unpushed.contains(&(second, PUSHED_ON_SERVER)));
    assert!(host().unpushed.iter().all(|(who, _)| *who == second));
    common::stop();
    assert_eq!(host().unpushed, []);
}
