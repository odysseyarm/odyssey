//! Enforces the evolution rules of the `v1` module documentation against recorded fixtures.
//!
//! `tests/fixtures/v1-schema.json` holds the postcard schema of every root as the last release
//! recorded it. `tests/fixtures/data-schema-hashes.json` maps each released protocol version to
//! the data schema hash. Running with `UPDATE_POSTCARD_COMPATIBILITY=1` outside CI rewrites
//! both for the current protocol version.
#![cfg(feature = "schema")]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use odyssey_protocol::v1::frame::Message as _;
use odyssey_protocol::v1::{DongleToHost, HostMsg, HostToDongle, UnitMsg};
use odyssey_protocol::{DATA_SCHEMA_HASH, DEVICE_PROTOCOL};
use postcard_schema_ng::Schema as _;
use postcard_schema_ng::schema::DataModelType;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

const UPDATE: &str = "UPDATE_POSTCARD_COMPATIBILITY";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn updating() -> bool {
    if std::env::var_os(UPDATE).is_none() {
        return false;
    }
    assert!(
        std::env::var_os("CI").is_none(),
        "cannot rewrite baselines in CI"
    );
    true
}

fn to_json(schema: &DataModelType) -> Value {
    serde_json::to_value(schema).expect("serialize wire schema")
}

fn roots() -> BTreeMap<&'static str, Value> {
    BTreeMap::from([
        ("DongleToHost", to_json(DongleToHost::SCHEMA)),
        ("HostMsg", to_json(HostMsg::SCHEMA)),
        ("HostToDongle", to_json(HostToDongle::SCHEMA)),
        ("UnitMsg", to_json(UnitMsg::SCHEMA)),
    ])
}

fn mismatch(path: &str) -> Result<(), String> {
    Err(format!("{path}: wire schema changed"))
}

fn same(old: &Value, new: &Value, path: &str) -> Result<(), String> {
    if old == new { Ok(()) } else { mismatch(path) }
}

/// Fields of a struct or a struct variant.
///
/// `tail` allows appended `Option` fields. `propagate` passes tail position to the last field,
/// which only holds while nothing is appended behind it.
fn fields_compatible(
    old: &[Value],
    new: &[Value],
    path: &str,
    tail: bool,
    propagate: bool,
) -> Result<(), String> {
    if new.len() < old.len() {
        return Err(format!("{path}: fields removed"));
    }
    let grown = new.len() > old.len();
    if grown {
        if !tail {
            return Err(format!("{path}: fields appended outside the tail"));
        }
        if let Some(extra) = new[old.len()..]
            .iter()
            .find(|field| field["ty"].get("Option").is_none())
        {
            return Err(format!(
                "{path}: appended field {} is not an Option",
                extra["name"]
            ));
        }
    }
    let count = old.len();
    for (index, (old, new)) in old.iter().zip(new).enumerate() {
        let name = old["name"].as_str().unwrap_or("?");
        let path = format!("{path}.{name}");
        same(&old["name"], &new["name"], &path)?;
        let last = index + 1 == count;
        compatible(
            &old["ty"],
            &new["ty"],
            &path,
            tail && propagate && last && !grown,
        )?;
    }
    Ok(())
}

/// The data of a struct (`propagate` false) or of an enum variant (`propagate` true).
fn data_compatible(
    old: &Value,
    new: &Value,
    path: &str,
    tail: bool,
    propagate: bool,
) -> Result<(), String> {
    for kind in ["Newtype", "Tuple", "Struct"] {
        match (old.get(kind), new.get(kind)) {
            (Some(old), Some(new)) => {
                return match kind {
                    "Newtype" => compatible(old, new, path, tail && propagate),
                    "Tuple" => {
                        let (Some(old), Some(new)) = (old.as_array(), new.as_array()) else {
                            return mismatch(path);
                        };
                        if old.len() != new.len() {
                            return mismatch(path);
                        }
                        let count = old.len();
                        for (index, (old, new)) in old.iter().zip(new).enumerate() {
                            let last = index + 1 == count;
                            compatible(old, new, path, tail && propagate && last)?;
                        }
                        Ok(())
                    }
                    _ => {
                        let (Some(old), Some(new)) = (old.as_array(), new.as_array()) else {
                            return mismatch(path);
                        };
                        fields_compatible(old, new, path, tail, propagate)
                    }
                };
            }
            (None, None) => {}
            _ => return mismatch(path),
        }
    }
    same(old, new, path)
}

/// Whether `new` may replace `old` on the wire. `tail` marks a position at the end of a
/// message, where a struct may gain `Option` fields.
fn compatible(old: &Value, new: &Value, path: &str, tail: bool) -> Result<(), String> {
    let (Some(old_map), Some(new_map)) = (old.as_object(), new.as_object()) else {
        return same(old, new, path);
    };
    let Some((kind, old_inner)) = old_map.iter().next() else {
        return same(old, new, path);
    };
    let Some(new_inner) = new_map.get(kind).filter(|_| new_map.len() == 1) else {
        return mismatch(path);
    };
    match kind.as_str() {
        "Option" => compatible(old_inner, new_inner, path, tail),
        "Seq" => {
            same(&old_inner["max_len"], &new_inner["max_len"], path)?;
            compatible(
                &old_inner["element"],
                &new_inner["element"],
                &format!("{path}[]"),
                false,
            )
        }
        "Tuple" => {
            let (Some(old), Some(new)) = (old_inner.as_array(), new_inner.as_array()) else {
                return mismatch(path);
            };
            if old.len() != new.len() {
                return mismatch(path);
            }
            for (index, (old, new)) in old.iter().zip(new).enumerate() {
                compatible(old, new, &format!("{path}.{index}"), false)?;
            }
            Ok(())
        }
        "Struct" => {
            same(&old_inner["name"], &new_inner["name"], path)?;
            data_compatible(&old_inner["data"], &new_inner["data"], path, tail, false)
        }
        "Enum" => {
            same(&old_inner["name"], &new_inner["name"], path)?;
            let (Some(old), Some(new)) = (
                old_inner["variants"].as_array(),
                new_inner["variants"].as_array(),
            ) else {
                return Err(format!("{path}: expected variant list"));
            };
            if new.len() < old.len() {
                return Err(format!("{path}: variants removed"));
            }
            for (old, new) in old.iter().zip(new) {
                let name = old["name"].as_str().unwrap_or("?");
                let path = format!("{path}::{name}");
                same(&old["name"], &new["name"], &path)?;
                data_compatible(&old["data"], &new["data"], &path, tail, true)?;
            }
            Ok(())
        }
        _ => same(old_inner, new_inner, path),
    }
}

#[test]
fn roots_preserve_append_only_schema_compatibility() {
    let current = roots();
    let path = fixture("v1-schema.json");
    if updating() {
        fs::write(
            &path,
            serde_json::to_string_pretty(&current).expect("serialize schemas") + "\n",
        )
        .expect("write schema baseline");
        return;
    }
    let baseline: BTreeMap<String, Value> = serde_json::from_slice(
        &fs::read(&path)
            .expect("read the baseline; generate it with UPDATE_POSTCARD_COMPATIBILITY=1"),
    )
    .expect("parse schema baseline");
    assert!(
        baseline
            .keys()
            .map(String::as_str)
            .eq(current.keys().copied()),
        "root set changed"
    );
    for (name, old) in baseline {
        compatible(&old, &current[name.as_str()], &name, true)
            .unwrap_or_else(|error| panic!("{error}"));
    }
}

fn variant_count(root: &Value) -> usize {
    root["Enum"]["variants"]
        .as_array()
        .expect("message roots are enums")
        .len()
}

#[test]
fn message_variant_counts_match_the_schema() {
    let roots = roots();
    assert_eq!(
        usize::from(HostMsg::VARIANTS),
        variant_count(&roots["HostMsg"])
    );
    assert_eq!(
        usize::from(UnitMsg::VARIANTS),
        variant_count(&roots["UnitMsg"])
    );
    assert_eq!(
        usize::from(HostToDongle::VARIANTS),
        variant_count(&roots["HostToDongle"])
    );
    assert_eq!(
        usize::from(DongleToHost::VARIANTS),
        variant_count(&roots["DongleToHost"])
    );
}

fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                canonical(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// First eight bytes of the SHA-256 of the canonical JSON of a schema: sorted keys, no spaces.
fn schema_hash(schema: &Value) -> [u8; 8] {
    let mut text = String::new();
    canonical(schema, &mut text);
    let digest = Sha256::digest(text.as_bytes());
    digest[..8].try_into().expect("a digest has 32 bytes")
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        write!(out, "{byte:02x}").expect("writing to a String cannot fail");
        out
    })
}

fn version_key(version: [u16; 3]) -> String {
    format!("{}.{}.{}", version[0], version[1], version[2])
}

#[test]
fn data_schema_hash_matches_the_constant_and_the_released_entry() {
    let computed = schema_hash(&to_json(UnitMsg::SCHEMA));
    let version = version_key(DEVICE_PROTOCOL);
    let path = fixture("data-schema-hashes.json");
    let read = || -> BTreeMap<String, String> {
        serde_json::from_slice(&fs::read(&path).expect("read the hash fixture"))
            .expect("parse the hash fixture")
    };
    if updating() {
        let mut hashes = if path.exists() {
            read()
        } else {
            BTreeMap::new()
        };
        hashes.insert(version, hex(&computed));
        fs::write(
            &path,
            serde_json::to_string_pretty(&hashes).expect("serialize hashes") + "\n",
        )
        .expect("write hash fixture");
        return;
    }
    let hashes = read();
    assert_eq!(
        hashes.get(&version).map(String::as_str),
        Some(hex(&computed).as_str()),
        "the data schema changed without a new protocol entry: bump DEVICE_PROTOCOL and add \
         \"{version}\": \"{}\" to data-schema-hashes.json. Never edit an existing entry.",
        hex(&computed)
    );
    assert_eq!(
        hex(&DATA_SCHEMA_HASH),
        hex(&computed),
        "set DATA_SCHEMA_HASH to {computed:?}"
    );
    for key in hashes.keys() {
        let parts: Vec<u16> = key
            .split('.')
            .map(|part| part.parse().expect("numeric protocol version"))
            .collect();
        assert!(
            parts.len() == 3 && parts <= DEVICE_PROTOCOL.to_vec(),
            "{key} is not a protocol version this build knows"
        );
    }
}

#[test]
fn the_hash_ignores_key_order_and_sees_every_change() {
    let one = json!({"a": [1, {"y": 2, "x": 3}], "b": "text"});
    let two = json!({"b": "text", "a": [1, {"x": 3, "y": 2}]});
    assert_eq!(schema_hash(&one), schema_hash(&two));
    let changed = json!({"a": [1, {"x": 3, "y": 2}], "b": "other"});
    assert_ne!(schema_hash(&one), schema_hash(&changed));
    let roots = roots();
    assert_ne!(
        schema_hash(&roots["UnitMsg"]),
        schema_hash(&roots["HostMsg"])
    );
}

fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn field(name: &str, ty: Value) -> Value {
    object([("name", Value::from(name)), ("ty", ty)])
}

fn named_struct(name: &str, fields: Vec<Value>) -> Value {
    let data = object([("Struct", Value::Array(fields))]);
    let body = object([("name", Value::from(name)), ("data", data)]);
    object([("Struct", body)])
}

fn variant(name: &str, data: Value) -> Value {
    object([("name", Value::from(name)), ("data", data)])
}

fn message(variants: Vec<Value>) -> Value {
    let body = object([
        ("name", Value::from("Message")),
        ("variants", Value::Array(variants)),
    ]);
    object([("Enum", body)])
}

fn option(ty: Value) -> Value {
    object([("Option", ty)])
}

fn ping(fields: Vec<Value>) -> Value {
    named_struct("Ping", fields)
}

#[test]
fn variants_are_append_only() {
    let one = message(vec![variant("A", json!("Unit"))]);
    let two = message(vec![
        variant("A", json!("Unit")),
        variant("B", json!("Unit")),
    ]);
    compatible(&one, &two, "Message", true).expect("an appended variant is compatible");
    assert!(compatible(&two, &one, "Message", true).is_err(), "removed");
    let swapped = message(vec![
        variant("B", json!("Unit")),
        variant("A", json!("Unit")),
    ]);
    assert!(
        compatible(&two, &swapped, "Message", true).is_err(),
        "reordered"
    );
    let renamed = message(vec![
        variant("A", json!("Unit")),
        variant("C", json!("Unit")),
    ]);
    assert!(
        compatible(&two, &renamed, "Message", true).is_err(),
        "renamed"
    );
}

#[test]
fn a_direct_payload_struct_may_gain_option_fields_at_its_end() {
    let old = message(vec![variant(
        "A",
        json!({"Newtype": ping(vec![field("count", json!("U8"))])}),
    )]);
    let gained = message(vec![variant(
        "A",
        json!({"Newtype": ping(vec![
            field("count", json!("U8")),
            field("extra", option(json!("U8"))),
        ])}),
    )]);
    compatible(&old, &gained, "Message", true).expect("an appended Option is compatible");

    let required = message(vec![variant(
        "A",
        json!({"Newtype": ping(vec![
            field("count", json!("U8")),
            field("extra", json!("U8")),
        ])}),
    )]);
    assert!(
        compatible(&old, &required, "Message", true).is_err(),
        "not an Option"
    );

    let retyped = message(vec![variant(
        "A",
        json!({"Newtype": ping(vec![field("count", json!("U16"))])}),
    )]);
    assert!(
        compatible(&old, &retyped, "Message", true).is_err(),
        "retyped"
    );
    let removed = message(vec![variant("A", json!({"Newtype": ping(vec![])}))]);
    assert!(
        compatible(&old, &removed, "Message", true).is_err(),
        "removed field"
    );
}

#[test]
fn structs_outside_the_tail_stay_frozen() {
    let inner = |extra: bool| {
        let mut fields = vec![field("count", json!("U8"))];
        if extra {
            fields.push(field("extra", option(json!("U8"))));
        }
        ping(fields)
    };
    let old_nested = message(vec![variant(
        "A",
        json!({"Newtype": named_struct("Outer", vec![field("inner", inner(false))])}),
    )]);
    let new_nested = message(vec![variant(
        "A",
        json!({"Newtype": named_struct("Outer", vec![field("inner", inner(true))])}),
    )]);
    assert!(
        compatible(&old_nested, &new_nested, "Message", true).is_err(),
        "nested"
    );

    let element = |extra: bool| json!({"Seq": {"element": inner(extra), "max_len": 4}});
    let old_list = message(vec![variant("A", json!({"Newtype": element(false)}))]);
    let new_list = message(vec![variant("A", json!({"Newtype": element(true)}))]);
    assert!(
        compatible(&old_list, &new_list, "Message", true).is_err(),
        "list element"
    );

    let old_head = message(vec![variant("A", json!({"Tuple": [inner(false), "U8"]}))]);
    let new_head = message(vec![variant("A", json!({"Tuple": [inner(true), "U8"]}))]);
    assert!(
        compatible(&old_head, &new_head, "Message", true).is_err(),
        "not last"
    );
    let old_last = message(vec![variant("A", json!({"Tuple": ["U8", inner(false)]}))]);
    let new_last = message(vec![variant("A", json!({"Tuple": ["U8", inner(true)]}))]);
    compatible(&old_last, &new_last, "Message", true).expect("last element is the tail");

    let bounded = |max: usize| json!({"Newtype": {"ByteArray": {"max_len": max}}});
    assert!(
        compatible(
            &message(vec![variant("A", bounded(98))]),
            &message(vec![variant("A", bounded(99))]),
            "Message",
            true
        )
        .is_err(),
        "bounds"
    );
}

#[test]
fn a_struct_variant_and_its_last_field_do_not_both_grow() {
    let body = |extra: bool| {
        let mut fields = vec![field("count", json!("U8"))];
        if extra {
            fields.push(field("extra", option(json!("U8"))));
        }
        ping(fields)
    };
    let request = |grown: bool, body_extra: bool| {
        let mut fields = vec![field("id", json!("U16")), field("body", body(body_extra))];
        if grown {
            fields.push(field("later", option(json!("U8"))));
        }
        message(vec![variant("Request", json!({"Struct": fields}))])
    };
    compatible(
        &request(false, false),
        &request(true, false),
        "Message",
        true,
    )
    .expect("a variant gains an Option");
    compatible(
        &request(false, false),
        &request(false, true),
        "Message",
        true,
    )
    .expect("the last field gains an Option");
    assert!(
        compatible(
            &request(false, false),
            &request(true, true),
            "Message",
            true
        )
        .is_err(),
        "both"
    );
    assert!(
        compatible(
            &request(false, false),
            &request(false, false),
            "Message",
            false
        )
        .is_ok(),
        "unchanged"
    );
    assert!(
        compatible(
            &request(false, false),
            &request(false, true),
            "Message",
            false
        )
        .is_err(),
        "outside the tail"
    );
}
