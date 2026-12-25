//! The capability to read the folder of one other plugin (`files.read.<folder>`): only with the
//! owner's approval, only that folder, only reading, and never the layer's own.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use common::{child, host, install, logged, results};
use soulshale_abi::hosting::child_state;

const READ: &str = "files.read.Guard";

/// What lies below a folder: each file with its content (a link with its target) and the time of
/// its last change.
fn tree(folder: &Path) -> BTreeMap<PathBuf, (String, Option<std::time::SystemTime>)> {
    let mut out = BTreeMap::new();
    let mut open = vec![folder.to_owned()];
    while let Some(dir) = open.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let kind = entry.metadata().unwrap();
            if kind.is_dir() {
                open.push(entry.path());
            }
            let text = if kind.is_symlink() {
                format!("{:?}", fs::read_link(entry.path()).unwrap())
            } else if kind.is_file() {
                fs::read_to_string(entry.path()).unwrap_or_default()
            } else {
                String::new()
            };
            out.insert(entry.path(), (text, kind.modified().ok()));
        }
    }
    out
}

/// A symbolic link; Windows lets only some accounts make one.
#[cfg(unix)]
fn link(target: impl AsRef<Path>, path: impl AsRef<Path>) {
    std::os::unix::fs::symlink(target, path).unwrap();
}

#[test]
fn a_guest_reads_one_folder_of_another_plugin() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let root = common::folder("other-folders");
    let plugins = root.join("plugins");
    let dir = plugins.join("wasm");
    let guard = plugins.join("Guard");
    for folder in [
        &dir,
        &guard.join("sub"),
        &guard.join("empty"),
        &plugins.join("Other"),
    ] {
        fs::create_dir_all(folder).unwrap();
    }
    host().dir.clone_from(&dir);
    fs::write(guard.join("config.yml"), "password: hunter2").unwrap();
    fs::write(guard.join("sub/deep.yml"), "deep").unwrap();
    fs::write(plugins.join("Other/config.yml"), "other").unwrap();
    // Also the capabilities nobody can grant with the command.
    fs::write(
        dir.join("permissions.toml"),
        "[grants]\nlayer = [\"files.read.wasm\"]\nupper = [\"files.read.WASM\"]\nup = [\"files.read...\"]\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        link("config.yml", guard.join("inside"));
        link("../wasm/permissions.toml", guard.join("out"));
        link(dir.join("permissions.toml"), guard.join("out-absolute"));
        link("../wasm", guard.join("out-folder"));
        link(".", guard.join("loop"));
        // Nobody ever writes into the pipe: opening it the usual way would wait forever.
        let pipe = std::process::Command::new("mkfifo")
            .arg(guard.join("pipe"))
            .status();
        assert!(pipe.unwrap().success());
        link("pipe", guard.join("to-pipe"));
    }
    #[cfg(unix)]
    let _socket = {
        // By a short path: the address of a socket has room for about 100 bytes.
        let short = std::env::temp_dir().join(format!("wasm-socket-{}", std::process::id()));
        let socket = std::os::unix::net::UnixListener::bind(&short).unwrap();
        fs::rename(&short, guard.join("socket")).unwrap();
        socket
    };
    let before = tree(&guard);
    for (id, capability) in [
        ("folders", READ),
        ("layer", "files.read.wasm"),
        ("upper", "files.read.WASM"),
        ("up", "files.read..."),
    ] {
        fs::create_dir_all(dir.join(id)).unwrap();
        fs::write(dir.join(id).join("mode"), "folders").unwrap();
        install(&dir, &wasm, id, &[capability], |_| {});
    }
    common::start();

    // Without the approval it does not run, and the console says what the approval means.
    assert!(child("folders").is_none());
    assert!(logged(&format!("`/wasm grant folders {READ}`")));
    assert!(logged(
        "Before you grant it: files.read.Guard lets it read every file in plugins/Guard"
    ));
    for id in ["layer", "upper", "up"] {
        assert!(child(id).is_none(), "{id}");
        assert!(results(&dir, id).is_empty(), "{id}");
    }
    assert!(logged(
        "`files.read.WASM` names no folder a plugin may read"
    ));
    let grant = |capability: &str| {
        host().messages.clear();
        common::wasm_command(7, &[("plugin", "folders"), ("capability", capability)])
    };
    for name in [
        "wasm",
        "WASM",
        "wasm.",
        "..",
        "../wasm",
        "Guard/../wasm",
        "",
    ] {
        assert_eq!(grant(&format!("files.read.{name}")), 0, "{name:?}");
    }
    assert_eq!(grant(READ), 1);
    let said = host().messages.concat();
    assert!(said.contains("also the passwords and keys"), "{said}");
    // The layer compiles it only now.
    common::run_until(|| child("folders").is_some_and(|c| c.state == child_state::ENABLED));

    let r = results(&dir, "folders");
    let read = |r: &[String], path: &str| -> Option<String> {
        let line = format!("read {path} ");
        let found = r.iter().find_map(|l| l.strip_prefix(&line)).unwrap();
        Some(found.strip_prefix("Ok(\"")?.strip_suffix("\")")?.to_owned())
    };
    let own = Some("password: hunter2".to_owned());
    assert_eq!(read(&r, "/plugins/Guard/config.yml"), own);
    assert_eq!(
        read(&r, "/plugins/Guard/sub/deep.yml").as_deref(),
        Some("deep")
    );
    if cfg!(unix) {
        assert_eq!(read(&r, "/plugins/Guard/inside"), own);
        assert_eq!(read(&r, "/plugins/Guard/sub/../loop/config.yml"), own);
    }
    const CLOSED: [&str; 15] = [
        "/plugins/Guard/out",
        "/plugins/Guard/out-absolute",
        "/plugins/Guard/out-folder/permissions.toml",
        "/plugins/Guard/late",
        "/plugins/Guard/pipe",
        "/plugins/Guard/to-pipe",
        "/plugins/Guard/socket",
        "/plugins/Guard/config.yml/",
        "/plugins/Guard/permissions.toml",
        "/plugins/Guard/../wasm/permissions.toml",
        "/plugins/Guard/sub/../../wasm/permissions.toml",
        "/plugins/Guard/../Other/config.yml",
        "/plugins/guard/config.yml",
        "/plugins/Other/config.yml",
        "/plugins/wasm/permissions.toml",
    ];
    for path in CLOSED {
        assert_eq!(read(&r, path), None, "{path}");
    }
    for line in ["list 1", "parent 0", "copy true"] {
        assert!(r.iter().any(|l| l == line), "{line}: {r:?}");
    }
    let place = r.iter().position(|l| l == "parent 0").unwrap();
    let changes = &r[place + 1..r.len() - 2];
    assert_eq!(changes.len(), 20, "{r:?}");
    for line in changes {
        assert!(
            line.ends_with(" false"),
            "it could change something: {line}"
        );
    }
    assert_eq!(tree(&guard), before, "the folder is as it was");

    // Links that come after the start lead nowhere, also one in place of the folder itself.
    #[cfg(unix)]
    {
        link("../wasm/permissions.toml", guard.join("late"));
        fs::rename(&guard, plugins.join("Moved")).unwrap();
        link("wasm", &guard);
        let guest = child("folders").unwrap();
        let command = host()
            .commands
            .iter()
            .find(|c| c.plugin == guest.id)
            .unwrap()
            .numbers
            .0;
        assert_eq!(common::run_command(guest.id, command, "again", &[]), 1);
        let r = results(&dir, "folders");
        let place = r.iter().rposition(|l| l == "again").unwrap();
        assert_eq!(read(&r[place..], "/plugins/Guard/config.yml"), own);
        for path in CLOSED {
            assert_eq!(read(&r[place..], path), None, "{path}");
        }
        assert_eq!(common::wasm_command(4, &[("plugin", "folders")]), 1);
        // It runs without the folder.
        common::run_until(|| {
            child("folders").is_some_and(|c| c.id != guest.id && c.state == child_state::ENABLED)
        });
        assert!(logged("Guard is a link, and links are not followed"));
        let r = results(&dir, "folders");
        let place = r.iter().rposition(|l| l == "load folders").unwrap();
        assert_eq!(read(&r[place..], "/plugins/Guard/config.yml"), None);
        for path in CLOSED {
            assert_eq!(read(&r[place..], path), None, "{path}");
        }
    }
    common::stop();
}
