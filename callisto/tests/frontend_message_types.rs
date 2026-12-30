//! Keeps the frontend's message types in step with the Rust ones.
//!
//! The files in `fe/callisto/src/generated/` are the TypeScript form of
//! [`RequestMsg`], [`ResponseMsg`] and everything they contain. The test here
//! generates them again and fails if a committed file is different. To bring
//! them up to date after changing a message, run this from `callisto/`:
//!
//! ```bash
//! UPDATE_MESSAGE_TYPES=1 cargo test --test frontend_message_types
//! ```

// Tests are exempt from these rules: see docs/code_review_guide.md.
#![allow(clippy::unwrap_used, clippy::wildcard_enum_match_arm)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use callisto::payloads::{RequestMsg, ResponseMsg};
use syn::{Attribute, Fields, Item, Type};
use ts_rs::{Config, TS};

/// Fields the server could leave out as far as their types say, but never does.
///
/// A ship is given a crew when she is made or loaded, before any client is sent her.
const ALWAYS_SENT: [&str; 1] = ["Ship.crew"];

/// Reads the TypeScript files in `dir`, by file name. A directory that isn't there has none.
fn read_types(dir: &Path) -> BTreeMap<String, String> {
  let Ok(entries) = fs::read_dir(dir) else {
    return BTreeMap::new();
  };
  entries
    .map(|entry| entry.unwrap().path())
    .filter(|path| path.extension().is_some_and(|extension| extension == "ts"))
    .map(|path| {
      let name = path.file_name().unwrap().to_string_lossy().into_owned();
      (name, fs::read_to_string(&path).unwrap())
    })
    .collect()
}

#[test]
fn frontend_message_types_are_current() {
  let fresh_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("frontend_message_types");
  if fresh_dir.exists() {
    fs::remove_dir_all(&fresh_dir).unwrap();
  }
  // JSON.parse reads every number as a `number`, however large its Rust type.
  let config = Config::new().with_out_dir(&fresh_dir).with_large_int("number");
  RequestMsg::export_all(&config).unwrap();
  ResponseMsg::export_all(&config).unwrap();
  let fresh = read_types(&fresh_dir);

  let committed_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fe/callisto/src/generated");
  let committed = read_types(&committed_dir);

  let stale: BTreeSet<&String> = fresh
    .keys()
    .chain(committed.keys())
    .filter(|name| fresh.get(*name) != committed.get(*name))
    .collect();

  if std::env::var_os("UPDATE_MESSAGE_TYPES").is_some() {
    fs::create_dir_all(&committed_dir).unwrap();
    for name in stale {
      match fresh.get(name) {
        Some(contents) => fs::write(committed_dir.join(name), contents).unwrap(),
        None => fs::remove_file(committed_dir.join(name)).unwrap(),
      }
    }
    return;
  }

  assert!(
    stale.is_empty(),
    "The TypeScript message types in fe/callisto/src/generated don't match the Rust ones: {stale:?}.\n\
     Run this from callisto/ and commit the result: UPDATE_MESSAGE_TYPES=1 cargo test --test frontend_message_types"
  );
}

/// Whether one of `attributes` is `#[name(...)]` with `option` among what it lists.
fn lists(attributes: &[Attribute], name: &str, option: &str) -> bool {
  attributes
    .iter()
    .filter(|attribute| attribute.path().is_ident(name))
    .filter_map(|attribute| attribute.meta.require_list().ok())
    .any(|list| list.tokens.clone().into_iter().any(|token| token.to_string() == option))
}

/// The fields in `fields` that the server can leave out of a message and that
/// ts-rs would still call required. `container` is the attributes of the struct
/// or enum they are in.
fn wrongly_required(container: &[Attribute], fields: &Fields) -> Vec<String> {
  let skips_none = container
    .iter()
    .any(|attribute| attribute.path().is_ident("skip_serializing_none"));
  fields
    .iter()
    .filter(|field| {
      let is_option = matches!(&field.ty, Type::Path(path) if path.path.segments.last().unwrap().ident == "Option");
      let left_out = lists(&field.attrs, "serde", "skip_serializing_if") || (skips_none && is_option);
      let stated = lists(&field.attrs, "ts", "optional") || lists(&field.attrs, "ts", "skip");
      // A container's `optional_fields` makes its `Option`s optional and every other field required.
      let inferred = if lists(container, "ts", "optional_fields") {
        is_option
      } else {
        lists(&field.attrs, "serde", "skip_serializing_if") && lists(&field.attrs, "serde", "default")
      };
      left_out && !stated && !inferred
    })
    .map(|field| {
      field
        .ident
        .as_ref()
        .map_or_else(|| "(unnamed)".to_string(), ToString::to_string)
    })
    .collect()
}

/// ts-rs can't always tell that a field may be left out of a message, and the
/// check above can't notice, so this looks for one whose `#[ts(...)]` is missing.
#[test]
fn fields_that_can_be_left_out_are_optional() {
  let mut checked = 0;
  let mut wrong = Vec::new();
  for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("src")).unwrap() {
    let source = fs::read_to_string(entry.unwrap().path()).unwrap();
    for item in syn::parse_file(&source).unwrap().items {
      let (name, attributes, groups) = match item {
        Item::Struct(item) => (item.ident, item.attrs, vec![item.fields]),
        Item::Enum(item) => {
          let groups = item.variants.into_iter().map(|variant| variant.fields).collect();
          (item.ident, item.attrs, groups)
        }
        _ => continue,
      };
      // With `as`, the type takes its form from another one, which is checked instead.
      if !lists(&attributes, "derive", "TS") || lists(&attributes, "ts", "as") {
        continue;
      }
      checked += 1;
      for fields in &groups {
        wrong.extend(
          wrongly_required(&attributes, fields)
            .into_iter()
            .map(|field| format!("{name}.{field}"))
            .filter(|field| !ALWAYS_SENT.contains(&field.as_str())),
        );
      }
    }
  }
  assert!(checked > 80, "Only {checked} message types were found in src/");
  assert!(
    wrong.is_empty(),
    "The server can leave these fields out, but their TypeScript types say they are always there: {wrong:?}.\n\
     Add #[ts(optional)] to an Option, or #[ts(optional, as = \"Option<_>\")] to any other type."
  );
}
