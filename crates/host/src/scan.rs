//! Commands in data a guest writes: a block, an entity or an item can hold a command that the
//! server runs later with the rights of a command block, not of the guest.
//!
//! Such a command is the text `Command` of a command block or its minecart, at any depth (in a
//! spawner, a falling block, a container, an item's block data), and a `run_command` click on a
//! sign. A click in other texts runs with the player's own rights. Custom data stays out: the
//! server never reads it.

use std::io::Read as _;

use soulshale_nbt::{Budget, Compound, Tag};

/// Whether the server only keeps what is under a key, for plugins.
pub fn is_custom(key: &str) -> bool {
    matches!(
        key,
        "minecraft:custom_data" | "custom_data" | "PublicBukkitValues" | "BukkitValues"
    )
}

/// Whether bytes can hold what [`tag`] finds: a quick look that spares most data the parsing.
/// `C1` and `E0` start the long forms of plain letters that the NBT string encoding allows.
pub fn maybe(bytes: &[u8]) -> bool {
    memchr::memchr2(0xc1, 0xe0, bytes).is_some()
        || memchr::memmem::find(bytes, b"ommand").is_some()
        || memchr::memmem::find(bytes, b"interpret").is_some()
}

/// [`maybe`] of a text with escapes.
fn maybe_text(text: &str) -> bool {
    text.contains('\\') || text.contains("ommand") || text.contains("interpret")
}

/// Whether SNBT holds a command. What does not parse counts as one: this layer may be older
/// than the server.
pub fn snbt(text: &str) -> bool {
    maybe_text(text) && soulshale_nbt::snbt::parse(text).map_or(true, |t| tag(&t))
}

/// Whether binary NBT (a named compound) holds a command, as [`snbt`].
pub fn nbt(bytes: &[u8]) -> bool {
    maybe(bytes)
        && soulshale_nbt::read::read_named(&mut &bytes[..], &mut Budget::record(bytes.len()))
            .map_or(true, |c| compound(&c))
}

/// Whether a structure file, compressed or not, holds a command.
pub fn file(bytes: &[u8]) -> bool {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return nbt(bytes);
    }
    let mut plain = Vec::new();
    match flate2::read::GzDecoder::new(bytes).read_to_end(&mut plain) {
        Ok(_) => nbt(&plain),
        Err(_) => true,
    }
}

/// Whether the lines of a sign (a JSON array of texts) hold a command.
pub fn sign_json(json: &str) -> bool {
    maybe_text(json)
        && serde_json::from_str(json).map_or(true, |v| sign(&soulshale_nbt::json::to_nbt(&v)))
}

/// Whether an advancement (JSON) has a function as its reward.
pub fn reward_function(json: &str) -> bool {
    let maybe = json.contains("function") || json.contains('\\');
    maybe
        && serde_json::from_str::<serde_json::Value>(json).map_or(true, |v| {
            v.get("rewards")
                .is_some_and(|r| r.get("function").is_some())
        })
}

fn tag(t: &Tag) -> bool {
    match t {
        Tag::Compound(c) => compound(c),
        Tag::List(l) => l.0.iter().any(tag),
        _ => false,
    }
}

fn compound(c: &Compound) -> bool {
    c.iter().any(|(key, value)| match (key, value) {
        ("Command", Tag::String(command)) => !command.is_empty(),
        ("front_text" | "back_text", side) => sign(side) || tag(side),
        _ => !is_custom(key) && tag(value),
    })
}

/// Whether a text on a sign runs a command, or takes in a text from elsewhere that may.
fn sign(t: &Tag) -> bool {
    match t {
        Tag::Compound(c) => c.iter().any(|(key, value)| match (key, value) {
            ("action", Tag::String(action)) => action == "run_command",
            ("interpret", v) => v.as_i64() != Some(0),
            _ => sign(value),
        }),
        Tag::List(l) => l.0.iter().any(sign),
        // A text in the JSON form of older versions.
        Tag::String(s) => s.trim_start().starts_with(['{', '[']) && sign_json(s),
        _ => false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a test: a failed step fails it")]
mod tests {
    use super::*;
    use std::io::Write as _;

    const COMMANDS: [&str; 13] = [
        "{Command:\"op Alex\"}",
        "{auto:1b,'\\u0043ommand':\"say hi\"}",
        "{SpawnData:{entity:{id:\"command_block_minecart\",Command:\"say hi\"}}}",
        "{BlockState:{Name:\"command_block\"},TileEntityData:{Command:\"say hi\"}}",
        "{Passengers:[{id:\"command_block_minecart\",Command:\"say hi\"}]}",
        "{entities:[{id:\"pig\",Passengers:[{id:\"boat\",Passengers:[{id:\"command_block_minecart\",Command:\"say hi\"}]}]}]}",
        "{id:\"command_block\",components:{\"minecraft:block_entity_data\":{id:\"command_block\",Command:\"say hi\"}}}",
        "{Items:[{id:\"chest\",components:{\"minecraft:container\":[{slot:0,item:{id:\"x\",components:{\"minecraft:entity_data\":{Command:\"say hi\"}}}}]}}]}",
        "{front_text:{messages:[\"\",{text:\"x\",click_event:{action:\"run_command\",command:\"say hi\"}},\"\",\"\"]}}",
        "{back_text:{messages:[{text:\"\",extra:[{text:\"x\",click_event:{action:\"run_command\",command:\"say hi\"}}]}]}}",
        "{front_text:{messages:[{nbt:\"x\",block:\"0 0 0\",interpret:1b}]}}",
        "{front_text:{messages:['{\"text\":\"\",\"click_event\":{\"action\":\"run_\\\\u0063ommand\",\"command\":\"a\"}}']}}",
        "{Command:\"op Alex\"",
    ];

    const PLAIN: [&str; 7] = [
        "{Items:[{Slot:0b,id:\"minecraft:stone\",count:1}]}",
        "{Command:\"\",auto:0b}",
        "{front_text:{messages:[\"run_command\",\"my command\",\"\",\"\"]}}",
        "{front_text:{messages:[{text:\"x\",click_event:{action:\"open_url\",url:\"https://a/command\"}}]}}",
        "{components:{\"minecraft:custom_data\":{Command:\"warp spawn\"}}}",
        "{PublicBukkitValues:{\"npc:x\":{Command:\"warp spawn\"}}}",
        "{components:{\"minecraft:lore\":[{text:\"x\",click_event:{action:\"run_command\",command:\"warp\"}}]}}",
    ];

    fn binary(text: &str) -> Vec<u8> {
        let c = soulshale_nbt::snbt::parse_compound(text).unwrap();
        let mut out = Vec::new();
        soulshale_nbt::write::write_named("", &c, &mut out).unwrap();
        out
    }

    #[test]
    fn commands_are_found_at_any_depth() {
        for text in COMMANDS {
            assert!(snbt(text), "{text}");
            if soulshale_nbt::snbt::parse(text).is_ok() {
                assert!(nbt(&binary(text)), "{text}");
            }
        }
        for text in PLAIN {
            assert!(!snbt(text), "{text}");
            assert!(!nbt(&binary(text)), "{text}");
        }
    }

    #[test]
    fn commands_are_found_in_structure_files_and_long_letter_forms() {
        let zip = |bytes: &[u8]| {
            let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            z.write_all(bytes).unwrap();
            z.finish().unwrap()
        };
        let with = binary("{blocks:[{pos:[0,0,0],state:0,nbt:{Command:\"say hi\"}}]}");
        assert!(file(&with) && file(&zip(&with)));
        let without = binary("{blocks:[{pos:[0,0,0],state:0,nbt:{Items:[]}}]}");
        assert!(!file(&without) && !file(&zip(&without)));
        // `C` as two bytes.
        let long = [&b"\x0a\0\0\x08\0\x08\xc1\x83ommand\0\x01x\0"[..]].concat();
        assert!(nbt(&long));
    }

    #[test]
    fn a_sign_and_an_advancement_in_json() {
        let click = r#"["",{"text":"x","click_event":{"action":"run_command","command":"a"}}]"#;
        assert!(sign_json(click));
        assert!(!sign_json(r#"["run_command","x","",""]"#));
        assert!(reward_function(r#"{"rewards":{"function":"a:b"}}"#));
        assert!(reward_function(r#"{"rewards":{"functi\u006fn":"a:b"}}"#));
        assert!(!reward_function(
            r#"{"rewards":{"experience":5},"display":{"title":"function"}}"#
        ));
    }
}
