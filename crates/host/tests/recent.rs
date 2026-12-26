//! Generators and last saves of worlds, the pitch of a new world's spawn, selections from a
//! command's text, permission nodes nobody can tell about, lag measurements, the worlds of a backup
//! and bans: what a plugin gets of them, and what only with the owner's approval.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::recent::{ban_change, report_finish};
use common::{child, host, install, logged, results};
use soulshale_abi::status;

#[test]
fn a_plugin_measures_lag_reads_backups_and_hears_of_bans_only_with_approval() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("recent");
    let needs = [
        "backups.read",
        "server.jobs",
        "server.lists",
        "worlds.manage",
    ];
    std::fs::write(
        dir.join("permissions.toml"),
        format!("[grants]\napproved = {needs:?}\n"),
    )
    .unwrap();
    for id in ["approved", "asking"] {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), "recent").unwrap();
        install(&dir, &wasm, id, &[], |m| {
            m.optional_permissions = needs.map(|c| (c.to_owned(), "Tries it".to_owned())).into();
            if id == "asking" {
                m.permissions.retain(|p| p != "lifecycle");
            }
        });
    }
    common::start();
    ban_change();
    report_finish();
    for id in ["approved", "asking"] {
        let guest = child(id).unwrap().id;
        let number = host()
            .commands
            .iter()
            .find(|c| c.plugin == guest)
            .unwrap()
            .numbers
            .0;
        assert_eq!(common::run_command(guest, number, "pick", &[]), 1);
    }
    let pitches = std::mem::take(&mut host().pitches);
    let (approved, asking) = (results(&dir, "approved"), results(&dir, "asking"));
    let asked = |capability| logged(&format!("/wasm grant asking {capability}"));
    let asked = needs.map(asked);
    common::stop();

    let all = |plugin: &str, lag: &str, world: i32, backup: &str, ban: &[&str]| {
        let mut lines = vec![
            "load recent".to_owned(),
            format!("generators plugin:bukkit {plugin:?}"),
            "last save 1700".to_owned(),
            "nodes Undefined Unknown".to_owned(),
            format!("lag {lag}"),
            format!("world {world}"),
            format!("backup {backup}"),
            "enable recent".to_owned(),
        ];
        lines.extend(ban.iter().map(|&l| l.to_owned()));
        lines.push("report 105".to_owned());
        lines.push(format!("players {:?}", Ok::<_, i32>(1)));
        lines.push(format!("entities {:?}", Ok::<_, i32>(0)));
        lines.push(format!("two {:?}", Err::<i32, _>(status::INVALID_ARGUMENT)));
        lines
    };
    let ban = ["ban true 192.0.2.7 spam Server Some(5000)"];
    let not_found = status::NOT_FOUND;
    let held = format!("Ok(true) Ok(false) Err({not_found})");
    assert_eq!(
        approved,
        all("openbukkit", "Ok(105)", not_found, &held, &ban)
    );
    let denied = format!("Err({})", status::DENIED);
    let refused = [denied.as_str(); 3].join(" ");
    assert_eq!(asking, all("", &denied, status::DENIED, &refused, &[]));
    assert_eq!(pitches, [-30.0]);
    assert_eq!(asked, [true; 4]);
}
