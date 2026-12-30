//! Both SDKs have the same calls, events and errors. Whatever only one of them has is listed here
//! with the reason.

use std::collections::BTreeSet;

type Names = BTreeSet<String>;

/// Checks that the C SDK has `c`, the UniFFI SDK has `uniffi`, and that they differ only in names
/// that `only_c` and `only_uniffi` list.
fn assert_same(c: &Names, uniffi: &Names, only_c: &[&str], only_uniffi: &[&str]) {
    let names = |list: &[&str]| list.iter().map(ToString::to_string).collect::<Names>();
    let missing_in_uniffi: Names = c.difference(uniffi).cloned().collect();
    assert_eq!(missing_in_uniffi, names(only_c), "only in C");
    let missing_in_c: Names = uniffi.difference(c).cloned().collect();
    assert_eq!(missing_in_c, names(only_uniffi), "only in C# and Python");
}

fn parse(path: &str) -> syn::File {
    let path = format!("{}/{path}", env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
    syn::parse_file(&source).expect("valid Rust")
}

fn variants(file: &syn::File, name: &str) -> Names {
    let of_enum = file.items.iter().find_map(|item| match item {
        syn::Item::Enum(item) if item.ident == name => Some(&item.variants),
        _ => None,
    });
    let variants = of_enum.unwrap_or_else(|| panic!("no enum {name}")).iter();
    variants.map(|variant| variant.ident.to_string()).collect()
}

/// The exported functions of the C SDK that start with `prefix`, without it.
fn functions(file: &syn::File, prefix: &str) -> Names {
    let functions = file.items.iter().filter_map(|item| match item {
        syn::Item::Fn(function) if function.sig.abi.is_some() => {
            let name = function.sig.ident.to_string();
            name.strip_prefix(prefix).map(ToOwned::to_owned)
        }
        _ => None,
    });
    functions.collect()
}

/// The methods that the UniFFI SDK exports for `class`.
fn methods(file: &syn::File, class: &str) -> Names {
    let exported = |block: &&syn::ItemImpl| {
        let is_export = |attribute: &syn::Attribute| {
            let path = &attribute.path().segments;
            path.iter().any(|segment| segment.ident == "export")
        };
        matches!(&*block.self_ty, syn::Type::Path(ty) if ty.path.is_ident(class))
            && block.attrs.iter().any(is_export)
    };
    let blocks = file.items.iter().filter_map(|item| match item {
        syn::Item::Impl(block) => Some(block),
        _ => None,
    });
    let items = blocks.filter(exported).flat_map(|block| &block.items);
    let names = items.filter_map(|item| match item {
        syn::ImplItem::Fn(method) => Some(method.sig.ident.to_string()),
        _ => None,
    });
    names.collect()
}

const UNIFFI: &str = "../odyssey-hub-client-uniffi/src";

#[test]
fn both_sdks_have_the_same_calls() {
    let c = functions(&parse("src/client.rs"), "client_");
    let uniffi = methods(&parse(&format!("{UNIFFI}/client.rs")), "Client");
    assert!(uniffi.contains("get_device_list"), "it reads the methods");
    // C# and Python free a client when nothing uses it anymore.
    // Deprecated, so C never got it.
    let deprecated = ["update_accessory_info_map"];
    assert_same(&c, &uniffi, &["free"], &deprecated);
}

#[test]
fn both_sdks_have_the_same_session() {
    let c = parse("src/session.rs");
    let uniffi = parse(&format!("{UNIFFI}/session.rs"));
    let session = functions(&c, "session_");
    assert_same(&session, &methods(&uniffi, "Session"), &["free"], &[]);
    let events = |file| variants(file, "SessionEvent");
    assert_same(&events(&c), &events(&uniffi), &[], &[]);
    let wrapper = concat!(env!("CARGO_MANIFEST_DIR"), "/include/ohc_extras.hpp");
    let wrapper = std::fs::read_to_string(wrapper).expect("the C++ wrapper");
    for name in session {
        assert!(wrapper.contains(&format!("session_{name}")), "C++: {name}");
    }
}

#[test]
fn both_sdks_have_the_same_events() {
    let c = parse("src/event.rs");
    let uniffi = parse(&format!("{UNIFFI}/ffi_common.rs"));
    let events = |file| variants(file, "Event");
    // Odyssey Desktop never sends an accessory event. The accessory list has what it would say.
    // Only 0.7.5 and older say how a pairing ended, so C never got these.
    let only_uniffi = ["AccessoryEvent", "DonglePairingResult"];
    assert_same(&events(&c), &events(&uniffi), &[], &only_uniffi);
    let kinds = |file| variants(file, "DeviceEventKind");
    assert_same(&kinds(&c), &kinds(&uniffi), &[], &["PairingResult"]);
}

#[test]
fn both_sdks_tell_the_same_failures_apart() {
    let c = parse("src/client.rs");
    let uniffi = parse(&format!("{UNIFFI}/client.rs"));
    let mut errors = variants(&uniffi, "ClientError");
    errors.append(&mut variants(&uniffi, "FailureReason"));
    // C has one kind for both. An app does the same about them.
    let connection = ["ConnectionFailure", "DesktopNotRunning"];
    assert_same(
        &variants(&c, "ClientError"),
        &errors,
        &["ConnectFailure"],
        &connection,
    );
    let outcomes = |file| variants(file, "ZeroOutcome");
    let uniffi = parse(&format!("{UNIFFI}/ffi_common.rs"));
    assert_same(&outcomes(&c), &outcomes(&uniffi), &[], &[]);
}
