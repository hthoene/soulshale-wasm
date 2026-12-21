//! A WebAssembly plugin's language files through the layer in a real plugin host: the `hello`
//! example, packed with its `lang/en_us.json` and `lang/ru_ru.json`, has its key rendered into
//! the system messages of a player of each locale, like a native plugin's.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::missing_panics_doc,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use soulshale_abi::events::event;
use soulshale_abi::network as net;
use soulshale_abi::status;
use soulshale_nbt::{Budget, Compound, List, Tag};
use soulshale_plugin_host::{
    Around, GameEvent, NoWorlds, PacketInterest, PacketProtocol, Peer, PluginHost, Protocol,
    Settings, Verdict, loader,
};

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

/// The `<locale>.json` files of a folder.
fn lang(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let locale = name.trim_end_matches(".json").to_owned();
            (locale, std::fs::read(e.path()).unwrap())
        })
        .collect();
    files.sort();
    files
}

#[test]
fn a_wasm_plugin_speaks_each_players_language() {
    let guest = common::build_guests(&["soulshale-wasm-example-hello"]).remove(0);
    let library = layer_library();
    let dir = std::env::temp_dir().join(format!("soulshale-wasm-lang-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let plugins = dir.join("plugins");
    // The layer's package, and the guest in the layer's folder (`plugins/wasm/`).
    let package = plugins.join("wasm-layer");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::copy(
        common::repo().join("package/plugin.toml"),
        package.join("plugin.toml"),
    )
    .unwrap();
    std::fs::copy(&library, package.join(library.file_name().unwrap())).unwrap();
    std::fs::create_dir_all(plugins.join("wasm")).unwrap();
    let bytes = std::fs::read(&guest).unwrap();
    let component = soulshale_wasm_manifest::read(&bytes).unwrap();
    let api = soulshale_wasm_manifest::api(&component.imports);
    let manifest = soulshale_wasm_manifest::Manifest {
        id: "hello".to_owned(),
        name: "hello".to_owned(),
        version: "1.0.0".to_owned(),
        permissions: soulshale_wasm_manifest::safe_capabilities(&api),
        api,
        ..Default::default()
    };
    let files = lang(&common::repo().join("examples/hello/lang"));
    let packed = soulshale_wasm_manifest::write_with(&bytes, &manifest, Some(&files)).unwrap();
    assert_eq!(
        soulshale_wasm_manifest::read(&packed).unwrap().lang,
        files,
        "the component keeps its language files"
    );
    std::fs::write(plugins.join("wasm/hello.wasm"), packed).unwrap();

    let host = PluginHost::load(
        &plugins,
        Settings {
            enabled: true,
            skip_crashed: false,
            data_version: 1,
            packet_protocol: Some(Protocol(Arc::new(ChatProtocol))),
            ..Settings::default()
        },
    );
    host.enable_all(&mut NoWorlds);
    assert!(
        host.plugins().iter().any(|p| p == "hello"),
        "the guest loads: {:?}",
        host.list()
    );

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
