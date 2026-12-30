//! What takes the place of `gcs.rs` in a build without the `server` feature: no Google Cloud Storage at all.
//!
//! Local files work as usual, and a `gs://` path gives an error that says why.

// The functions have to look like the ones they replace, which wait for an answer.
#![allow(clippy::unused_async)]

use std::io::Error;

use crate::{GcsPath, GenerationWriteError};

/// A client that can't exist, so its methods can never be called.
pub(crate) enum GcsClient {}

impl GcsClient {
  /// Stand in for reading a whole object.
  pub(crate) async fn read(&self, _path: &GcsPath<'_>) -> Result<(Vec<u8>, i64), Error> {
    match *self {}
  }

  /// Stand in for reading a whole object that may not exist.
  pub(crate) async fn read_if_present(&self, _path: &GcsPath<'_>) -> Result<Option<(Vec<u8>, i64)>, Error> {
    match *self {}
  }

  /// Stand in for writing a whole object.
  pub(crate) async fn write(&self, _path: &GcsPath<'_>, _contents: Vec<u8>) -> Result<(), Error> {
    match *self {}
  }

  /// Stand in for writing a whole object if its live generation is the expected one.
  pub(crate) async fn write_if_generation(
    &self, _path: &GcsPath<'_>, _contents: Vec<u8>, _expected: i64,
  ) -> Result<i64, GenerationWriteError> {
    match *self {}
  }

  /// Stand in for listing a bucket.
  pub(crate) async fn list(&self, _bucket: &str) -> Result<Vec<(String, Option<i64>)>, Error> {
    match *self {}
  }

  /// Stand in for reading when an object was last changed.
  pub(crate) async fn last_modified(&self, _path: &GcsPath<'_>) -> Result<Option<i64>, Error> {
    match *self {}
  }
}

/// Refuse to reach Google Cloud Storage.
///
/// # Errors
/// Always returns an error.
pub(crate) async fn gcs_client() -> Result<GcsClient, Error> {
  Err(Error::other(
    "gs:// paths need callisto's `server` feature, which this program is built without",
  ))
}
