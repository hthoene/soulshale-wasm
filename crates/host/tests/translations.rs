//! Plugins as `soulshale-wasm build` makes them, in a real plugin host. A new project
//! (`soulshale-wasm new`) loads as a native plugin and as a WebAssembly plugin. The `hello`
//! example as a WebAssembly plugin has the key of its `lang/en_us.json` and `lang/ru_ru.json`
//! rendered into the system messages of a player of each locale, like a native plugin's, and
//! loads without a grant.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::missing_panics_doc,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};

use soulshale_abi::events::event;
use soulshale_abi::network as net;
use soulshale_abi::status;
use soulshale_nbt::{Budget, Compound, List, Tag};
use soulshale_plugin_host::{
    Around, GameEvent, NoWorlds, PacketInterest, PacketProtocol, Peer, PluginHost, Protocol,
    Settings, Verdict, loader,
};

/// What the server and its plugins log.
struct Log(Mutex<Vec<String>>);

static LOG: Log = Log(Mutex::new(Vec::new()));

impl log::Log for Log {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let line = record.args().to_string();
        eprintln!("{line}");
        self.0.lock().unwrap().push(line);
    }

    fn flush(&self) {}
}

/// A protocol with one play packet, `system_chat`: an id byte, a network NBT text and an
/// overlay byte.
struct ChatProtocol;

impl PacketProtocol for ChatProtocol {
    fn version(&self) -> i32 {
        0
    }

    fn names(&self, _state: u32, _direction: u32) -> &'static [&'static str] {
        &["minecraft:system_chat"]
    }

    fn interest(&self, _wanted: &[PacketInterest]) {}

    fn decode_value(&self, _: u32, _: u32, body: &[u8]) -> Result<Compound, (i32, String)> {
        let mut rest = body.get(1..).unwrap_or_default();
        soulshale_nbt::read::read_network(&mut rest, &mut Budget::new(1 << 20, 512))
            .ok()
            .flatten()
            .map(|content| Compound::new().with("content", content))
            .ok_or((status::INVALID_ARGUMENT, "no text".to_owned()))
    }

    fn encode_value(
        &self,
        _: u32,
        _: u32,
        id: i32,
        value: &Compound,
    ) -> Result<Vec<u8>, (i32, String)> {
        let content = value
            .get("content")
            .ok_or((status::INVALID_ARGUMENT, String::new()))?;
        Ok(chat(id, content))
    }
}

fn chat(id: i32, content: &Tag) -> Vec<u8> {
    let mut body = vec![u8::try_from(id).unwrap()];
    soulshale_nbt::write::write_network(content, &mut body).unwrap();
    body.push(0);
    body
}

/// The text a client shows for a component (texts and untranslated keys).
fn shown(tag: &Tag, out: &mut String) {
    match tag {
        Tag::String(s) => out.push_str(s),
        Tag::Compound(c) => {
            for key in ["text", "translate"] {
                if let Some(Tag::String(s)) = c.get(key) {
                    out.push_str(s);
                }
            }
            if let Some(Tag::List(l)) = c.get("extra") {
                l.0.iter().for_each(|t| shown(t, out));
            }
        }
        _ => {}
    }
}

/// Builds the layer's library (the native plugin) into a target folder of its own (the test
/// itself runs from the workspace's), without debug information: the host loads libraries of
/// at most 512 MiB.
fn layer_library() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| common::repo().join("target"), PathBuf::from)
        .join("layer-tests");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let built = Command::new(cargo)
        .current_dir(common::repo())
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .args(["build", "-q", "-p", "soulshale-wasm", "--target-dir"])
        .arg(&target)
        .status()
        .expect("run cargo")
        .success();
    assert!(built, "building the layer failed");
    target
        .join("debug")
        .join(loader::library_file("soulshale_wasm"))
}

/// Runs the tool `soulshale-wasm`; the plugins it builds go to the guests' target folder.
fn tool(args: &[&str]) -> String {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| common::repo().join("target"), PathBuf::from);
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let built = Command::new(&cargo)
        .current_dir(common::repo())
        .args(["build", "-q", "--locked", "-p", "soulshale-wasm-pack"])
        .args(["--target-dir".as_ref(), target.as_os_str()])
        .status()
        .expect("run cargo")
        .success();
    assert!(built, "building soulshale-wasm failed");
    let program = target
        .join("debug")
        .join(format!("soulshale-wasm{}", std::env::consts::EXE_SUFFIX));
    let out = Command::new(program)
        .args(args)
        .env("CARGO", &cargo)
        .env("CARGO_TARGET_DIR", target.join("guest-tests"))
        .output()
        .expect("run soulshale-wasm");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "soulshale-wasm {args:?}: {text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    text
}

/// A fresh folder of this process.
fn fresh(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("soulshale-wasm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Puts the layer into `plugins`, and the plugin `wasm` into the layer's folder.
fn install_layer(plugins: &Path, wasm: &Path) {
    let library = layer_library();
    let package = plugins.join("wasm-layer");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::create_dir_all(plugins.join("wasm")).unwrap();
    let manifest = common::repo().join("package/plugin.toml");
    std::fs::copy(manifest, package.join("plugin.toml")).unwrap();
    std::fs::copy(&library, package.join(library.file_name().unwrap())).unwrap();
    std::fs::copy(wasm, plugins.join("wasm").join(wasm.file_name().unwrap())).unwrap();
}

/// Starts a server's plugin host on `plugins` and enables what it loads.
fn start(plugins: &Path) -> PluginHost {
    // The first of the tests sets the logger.
    if log::set_logger(&LOG).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    LOG.0.lock().unwrap().clear();
    let host = PluginHost::load(
        plugins,
        Settings {
            enabled: true,
            skip_crashed: false,
            data_version: 1,
            packet_protocol: Some(Protocol(Arc::new(ChatProtocol))),
            ..Settings::default()
        },
    );
    host.enable_all(&mut NoWorlds);
    host
}

/// Checks that `host` runs the plugin `id`, and that nobody had to grant it anything.
fn runs(host: &PluginHost, id: &str) {
    let log = LOG.0.lock().unwrap().clone();
    common::no_grant_asked(id, log.iter().map(String::as_str));
    let plugins = host.plugins();
    assert!(plugins.iter().any(|p| p == id), "{id} loads: {log:#?}");
}

/// The hosts of the tests run one after another: they share the log.
static HOSTS: Mutex<()> = Mutex::new(());

#[test]
fn every_example_is_loaded_by_a_test() {
    let tests: String = std::fs::read_dir(common::repo().join("crates/host/tests"))
        .unwrap()
        .filter_map(|e| std::fs::read_to_string(e.unwrap().path()).ok())
        .collect();
    for example in std::fs::read_dir(common::repo().join("examples")).unwrap() {
        let example = example.unwrap();
        let name = example.file_name().into_string().unwrap();
        // The conformance guest calls every function; its test packs it with every capability.
        if name == "conformance" || !example.path().is_dir() {
            continue;
        }
        assert!(
            tests.contains(&format!("\"{name}\"")),
            "no test loads examples/{name} (common::install_example, common::run_example)"
        );
    }
}

#[test]
fn a_new_project_loads_as_a_native_and_as_a_wasm_plugin() {
    let _one = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = fresh("new");
    let project = dir.join("my-plugin");
    let path = project.to_str().unwrap();
    // The SDK and the adapter of this checkout, with the versions of its Cargo.lock.
    let repo = common::repo();
    tool(&["new", path, "--layer", repo.to_str().unwrap()]);
    std::fs::copy(repo.join("Cargo.lock"), project.join("Cargo.lock")).unwrap();
    let told = tool(&["build", path]);
    assert!(told.contains("runs on: every system"), "{told}");
    assert!(!told.contains("do not have"), "nothing is missing: {told}");

    // One server with each, as the two have one id.
    let native = dir.join("native");
    std::fs::create_dir_all(&native).unwrap();
    std::fs::copy(
        project.join("dist/my-plugin.soul"),
        native.join("my-plugin.soul"),
    )
    .unwrap();
    let wasm = dir.join("wasm");
    install_layer(&wasm, &project.join("dist/my-plugin.wasm"));
    for plugins in [native, wasm] {
        let host = start(&plugins);
        runs(&host, "my-plugin");
        host.disable_all(&mut NoWorlds);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_wasm_plugin_speaks_each_players_language() {
    let _one = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = fresh("lang");
    let example = common::repo().join("examples").join("hello");
    let (example, out) = (example.to_str().unwrap(), dir.to_str().unwrap());
    tool(&["build", example, "--wasm", "-o", out, "--", "--locked"]);
    let plugins = dir.join("plugins");
    install_layer(&plugins, &dir.join("hello.wasm"));
    let host = start(&plugins);
    runs(&host, "hello");

    let players = [(1u128, "ru_ru"), (2, "en_us")];
    for (player, locale) in players {
        host.game_event(
            None,
            &mut GameEvent {
                kind: event::PLAYER_CLIENT_OPTIONS,
                entity: player,
                key: locale,
                ..GameEvent::default()
            },
        );
    }
    let text = Compound::new()
        .with("translate", "hello.reply".to_owned())
        .with(
            "with",
            Tag::List(List(vec![Tag::String("Steve".to_owned())])),
        );
    let body = chat(0, &Tag::Compound(text));
    for ((player, locale), expected) in players.into_iter().zip(["Привет, Steve!", "Hello, Steve!"])
    {
        let peer = Peer {
            connection: u64::try_from(player).unwrap(),
            player,
            address: None,
        };
        let verdict = host.packet_clientbound(
            peer,
            net::packet_state::PLAY,
            0,
            &body,
            &mut Around::default(),
        );
        let Verdict::Replace(out) = verdict else {
            panic!("{locale}: the text stays untranslated");
        };
        let value = ChatProtocol.decode_value(0, 0, &out).unwrap();
        let mut seen = String::new();
        shown(value.get("content").unwrap(), &mut seen);
        assert_eq!(seen, expected, "{locale}");
    }
    host.disable_all(&mut NoWorlds);
    let _ = std::fs::remove_dir_all(&dir);
}
