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

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use callisto::payloads::{RequestMsg, ResponseMsg};
use ts_rs::{Config, TS};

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
