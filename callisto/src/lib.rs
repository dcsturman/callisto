// Tests are exempt from these rules: see docs/code_review_guide.md.
#![cfg_attr(
  test,
  allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::wildcard_enum_match_arm,
    clippy::iter_over_hash_type,
    clippy::clone_on_ref_ptr,
    clippy::redundant_clone,
    clippy::panic,
    clippy::unreachable,
    clippy::string_slice,
  )
)]
// `test_log::test` puts a line that starts the log ahead of a test's own body, so Clippy takes the items at the
// top of the body to come after a statement.  It also makes Clippy count the lines of long tests.
#![cfg_attr(test, allow(clippy::items_after_statements, clippy::too_many_lines))]

/// Lib for callisto
///
/// Most of our logic is in `main.rs` or `processor.rs`.  This files allows us to build the crate as a library for use
/// in integration tests, and as the rules of the game for the AI service and its training. Those leave out the `server`
/// feature, and with it the parts that only the running server needs. It also holds any general utility functions that
/// don't have a logical home elsewhere.
pub mod action;
#[cfg(feature = "server")]
pub mod ai_service;
pub mod authentication;
pub mod combat;
mod computer;
pub mod cover;
/// The flight computer's course solver, for measuring it on recorded problems.
pub mod solver {
  #[cfg(feature = "solver_corpus")]
  pub use crate::computer::take_corpus;
  pub use crate::computer::{solve_course, CourseProblem, FlightPathResult, PathMode};
}
pub mod crew;
pub mod disguise;
pub mod entity;
pub mod flight;
pub mod game_log;
#[cfg(feature = "server")]
mod gcs;
#[cfg(not(feature = "server"))]
#[path = "gcs_absent.rs"]
mod gcs;
pub mod gravity;
pub mod helm;
pub mod limits;
pub mod missile;
pub mod payloads;
pub mod planet;
#[cfg(feature = "server")]
pub mod player;
#[cfg(feature = "server")]
pub mod processor;
pub mod reload;
mod round;
mod rules_tables;
pub mod server;
pub mod service_auth;
pub mod sessions;
pub mod ship;
pub mod software;
pub mod summary;
pub mod tactics;
pub mod warhead;

#[macro_use]
mod cov_util;

#[cfg(all(test, feature = "server"))]
pub mod unit_tests;

#[cfg(feature = "server")]
pub use gcs::ensure_gcs_client;

use entity::MetaData;
use gcs::gcs_client;
use google_cloud_auth::credentials::AccessTokenCredentials;
use google_cloud_auth::errors::CredentialsError;
use once_cell::sync::OnceCell;
use serde::Deserialize;
use std::fs::File;
use std::io::{BufReader, Read};
use std::sync::{Arc, RwLock};
use std::time::Duration;

pub type ScenarioMetadataList = Vec<(String, MetaData)>;
type SharedScenarioMetadataList = Arc<ScenarioMetadataList>;

/// A single scenario file that failed to load. Surfaced server-side to the
/// owner (when known) so they see their broken scenario instead of silently
/// dropping it from the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioFailure {
  pub filename: String,
  pub owner: String,
  pub error: String,
}

pub type ScenarioFailureList = Vec<ScenarioFailure>;
type SharedScenarioFailureList = Arc<ScenarioFailureList>;

pub static SCENARIOS: OnceCell<RwLock<SharedScenarioMetadataList>> = OnceCell::new();
pub static SCENARIO_FAILURES: OnceCell<RwLock<SharedScenarioFailureList>> = OnceCell::new();
pub const LOG_FILE_USE: &str = "READ_FILE";
pub const LOG_AUTH_RESULT: &str = "LOGIN_ATTEMPT";
pub const LOGOUT: &str = "LOGOUT";
pub const LOG_SCENARIO_ACTIVITY: &str = "SCENARIO";

/// Maximum number of files read concurrently when loading a whole directory.
///
/// A directory load fans out one read per file. Against GCS each of those is a
/// separate HTTPS request, and issuing all of them simultaneously (79 designs,
/// 79 sockets) makes a handful fail at the transport layer on essentially every
/// attempt. A single read error fails the whole load, so the reload watcher
/// retries until one attempt happens to win: startup takes minutes and users
/// briefly see a spurious "failed to load" banner.
///
/// This is the same unbounded fan-out that made every file fetch its own OAuth
/// token before the clients were shared (see [`gcs_client`]), one layer down.
/// Eight in flight is enough to keep the pipe full while staying well inside
/// what the endpoint will accept. Local directories are fast either way.
pub const MAX_CONCURRENT_DIR_FILE_READS: usize = 8;

/// Replace the current global scenario metadata snapshot.
///
/// # Panics
///
/// Panics if the write lock is poisoned.
// Existing code, not yet checked against docs/code_review_guide.md.
#[expect(clippy::expect_used, clippy::clone_on_ref_ptr)]
pub fn replace_scenarios(scenarios: ScenarioMetadataList) {
  let scenarios = Arc::new(scenarios);
  let scenarios_lock = SCENARIOS.get_or_init(|| RwLock::new(scenarios.clone()));
  *scenarios_lock.write().expect("(replace_scenarios) Unable to update scenarios") = scenarios;
}

/// Return the current global scenario metadata snapshot.
///
/// # Panics
///
/// Panics if scenarios have not been initialized yet or if the read lock is poisoned.
#[must_use]
// Existing code, not yet checked against docs/code_review_guide.md.
#[expect(clippy::expect_used)]
pub fn get_scenarios_snapshot() -> SharedScenarioMetadataList {
  SCENARIOS
    .get()
    .expect("(get_scenarios_snapshot) Scenarios not loaded")
    .read()
    .expect("(get_scenarios_snapshot) Unable to read scenarios")
    .clone()
}

/// Replace the current global scenario-failure snapshot.
///
/// # Panics
///
/// Panics if the write lock is poisoned.
// Existing code, not yet checked against docs/code_review_guide.md.
#[expect(clippy::expect_used, clippy::clone_on_ref_ptr)]
pub fn replace_scenario_failures(failures: ScenarioFailureList) {
  let failures = Arc::new(failures);
  let failures_lock = SCENARIO_FAILURES.get_or_init(|| RwLock::new(failures.clone()));
  *failures_lock
    .write()
    .expect("(replace_scenario_failures) Unable to update scenario failures") = failures;
}

/// Return the current global scenario-failure snapshot. Returns an empty
/// list if the registry has not been initialized yet (e.g. before the first
/// scenario load completes).
///
/// # Panics
///
/// Panics if the read lock is poisoned.
#[must_use]
// Existing code, not yet checked against docs/code_review_guide.md.
#[expect(clippy::expect_used)]
pub fn get_scenario_failures_snapshot() -> SharedScenarioFailureList {
  SCENARIO_FAILURES.get().map_or_else(
    || Arc::new(Vec::new()),
    |lock| {
      lock
        .read()
        .expect("(get_scenario_failures_snapshot) Unable to read scenario failures")
        .clone()
    },
  )
}

/// Lenient owner extraction. Used when full scenario parse fails so we can
/// still tell which user owns the broken file. Reads only `metadata.owner`
/// from the JSON; if even that fails (truly malformed JSON), returns an
/// empty string. Never errors — best-effort by design.
#[must_use]
pub fn extract_scenario_owner(scenario_contents: &[u8]) -> String {
  #[derive(Deserialize)]
  struct OwnerOnly {
    #[serde(default)]
    metadata: MetaDataOwnerOnly,
  }
  #[derive(Deserialize, Default)]
  struct MetaDataOwnerOnly {
    #[serde(default)]
    owner: String,
  }
  serde_json::from_slice::<OwnerOnly>(scenario_contents).map_or_default(|o| o.metadata.owner)
}

/// How long to wait for Google to sign us in, which normally takes well under a second. Google's library sets no limit of
/// its own.
const GOOGLE_SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5);

/// Why there is no Google access token.
#[derive(Debug)]
pub enum GoogleTokenError {
  /// These credentials may give out a token later.
  Passing(CredentialsError),
  /// These credentials won't give out a token again, so they have to be replaced by new ones.
  Lasting(CredentialsError),
  /// No answer came in time. The credentials wait on that one request, so they have to be replaced as well.
  TimedOut,
}

impl GoogleTokenError {
  /// Whether only new credentials can help.
  ///
  /// # Returns
  /// `true` if the credentials that failed this way should be replaced.
  #[must_use]
  pub fn needs_new_credentials(&self) -> bool {
    match self {
      GoogleTokenError::Passing(_) => false,
      GoogleTokenError::Lasting(_) | GoogleTokenError::TimedOut => true,
    }
  }
}

impl std::fmt::Display for GoogleTokenError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      GoogleTokenError::Passing(e) | GoogleTokenError::Lasting(e) => write!(f, "{e}"),
      GoogleTokenError::TimedOut => write!(f, "no answer within {} s", GOOGLE_SIGN_IN_TIMEOUT.as_secs()),
    }
  }
}

impl std::error::Error for GoogleTokenError {}

/// Get an access token without waiting for ever. This only waits when the credentials hold no current token.
///
/// # Arguments
/// * `credentials` - What to sign in with.
///
/// # Returns
/// The token, without the `Bearer` in front.
///
/// # Errors
/// Returns an error if Google gives out no token in time. It says whether the credentials can still be used.
pub async fn google_access_token(credentials: &AccessTokenCredentials) -> Result<String, GoogleTokenError> {
  match tokio::time::timeout(GOOGLE_SIGN_IN_TIMEOUT, credentials.access_token()).await {
    Ok(Ok(token)) => Ok(token.token),
    Ok(Err(e)) if e.is_transient() => Err(GoogleTokenError::Passing(e)),
    Ok(Err(e)) => Err(GoogleTokenError::Lasting(e)),
    Err(_) => Err(GoogleTokenError::TimedOut),
  }
}

/// Where an object is in GCS.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "server"), allow(dead_code))]
struct GcsPath<'a> {
  /// The bucket's full name, `projects/_/buckets/<bucket>`.
  bucket: String,
  object: &'a str,
}

impl<'a> GcsPath<'a> {
  /// Read a `gs://<bucket>/<object>` path.
  ///
  /// # Arguments
  /// * `filename` - The path, of either kind.
  ///
  /// # Returns
  /// The path, or `None` if `filename` is a local file.
  ///
  /// # Errors
  /// Returns an error if the path names no bucket or no object.
  fn parse(filename: &'a str) -> Result<Option<Self>, std::io::Error> {
    let Some(rest) = filename.strip_prefix("gs://") else {
      return Ok(None);
    };
    match rest.split_once('/') {
      Some((bucket, object)) if !bucket.is_empty() && !object.is_empty() => Ok(Some(GcsPath {
        bucket: gcs_bucket_name(bucket),
        object,
      })),
      _ => Err(std::io::Error::other(format!("Malformed GCS path: {filename}"))),
    }
  }
}

/// The full name Google's library wants for a bucket.
///
/// # Arguments
/// * `bucket` - The bucket's short name, as in a `gs://` path.
///
/// # Returns
/// The name with its `projects/_/buckets/` prefix.
fn gcs_bucket_name(bucket: &str) -> String {
  format!("projects/_/buckets/{bucket}")
}

/// Build a deterministic fingerprint of a directory by listing files and their last-modified timestamps.
///
/// This runs every [`RELOAD_POLL_INTERVAL`](crate) tick, so it takes its
/// timestamps from the directory listing itself rather than issuing a metadata
/// request per file — one GCS request per poll instead of one per design.
///
/// # Errors
///
/// Returns an error if the directory cannot be listed.
pub async fn get_local_or_cloud_dir_fingerprint(
  dir: &str,
) -> Result<Vec<(String, Option<i64>)>, Box<dyn std::error::Error>> {
  let mut fingerprint = list_local_or_cloud_dir_with_timestamps(dir).await?;
  fingerprint.sort_unstable();

  Ok(fingerprint)
}

/**
 * Read a file from the local filesystem or GCS.
 * Given this function returns all the content in the file, its not great for large files, but 100% okay
 * for config files and scenarios (as is our case).
 * General utility routine to be used in a few places.
 *
 * # Errors
 *
 * Will return `Err` if the file cannot be read or if GCS cannot be reached (depending on url of file)
 *
 */
pub async fn read_local_or_cloud_file(filename: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
  debug!("(read_local_or_cloud_file) Reading file {filename}");
  if let Some(path) = GcsPath::parse(filename)? {
    let (contents, _) = gcs_client().await?.read(&path).await?;
    Ok(contents)
  } else {
    // Read the file locally
    let file = File::open(filename)?;
    let mut buf_reader = BufReader::new(file);
    let mut content: Vec<u8> = Vec::with_capacity(1024);
    buf_reader.read_to_end(&mut content)?;
    Ok(content)
  }
}

/// Read a file's bytes plus its GCS generation number (or `None` for local
/// files). Used by callers that intend to follow up with a generation-guarded
/// write so they can detect concurrent modification.
///
/// # Errors
/// Returns an error if the file cannot be read or if GCS cannot be reached.
pub async fn read_local_or_cloud_file_with_generation(
  filename: &str,
) -> Result<(Vec<u8>, Option<i64>), Box<dyn std::error::Error>> {
  if let Some(path) = GcsPath::parse(filename)? {
    // If the object doesn't exist we still want a clean (empty bytes, None) result so the
    // caller can write a fresh object with `if_generation_match=0`.
    let found = gcs_client().await?.read_if_present(&path).await?;
    Ok(found.map_or((Vec::new(), None), |(contents, generation)| (contents, Some(generation))))
  } else {
    match tokio::fs::read(filename).await {
      Ok(data) => Ok((data, None)),
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((Vec::new(), None)),
      Err(e) => Err(Box::new(e)),
    }
  }
}

/// Error returned by [`write_local_or_cloud_file_if_generation_match`].
/// `PreconditionFailed` indicates the GCS generation precondition (HTTP 412)
/// was rejected and the caller should re-read and retry. `Other` wraps any
/// non-precondition error.
#[derive(Debug)]
pub enum GenerationWriteError {
  PreconditionFailed,
  Other(Box<dyn std::error::Error + Send + Sync>),
}

impl std::fmt::Display for GenerationWriteError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      GenerationWriteError::PreconditionFailed => write!(f, "GCS precondition failed (generation mismatch)"),
      GenerationWriteError::Other(e) => write!(f, "{e}"),
    }
  }
}

impl std::error::Error for GenerationWriteError {}

/// Write bytes to a file with an optional GCS generation precondition. For
/// local paths the precondition is a no-op. For `gs://` paths the request
/// uses `if_generation_match`: `Some(gen)` requires the live object to be at
/// generation `gen`; `None` means "create-only" (`if_generation_match=0`),
/// which only succeeds when there is no live version. Returns the new
/// generation on success.
///
/// # Errors
/// Returns `GenerationWriteError::PreconditionFailed` on HTTP 412 from GCS.
/// Returns `GenerationWriteError::Other` for any other failure (network,
/// auth, local I/O).
pub async fn write_local_or_cloud_file_if_generation_match(
  filename: &str, contents: Vec<u8>, expected: Option<i64>,
) -> Result<i64, GenerationWriteError> {
  debug!(
    "(write_local_or_cloud_file_if_generation_match) Writing {} bytes to {filename} (expected gen={:?})",
    contents.len(),
    expected
  );

  if let Some(path) = GcsPath::parse(filename).map_err(|e| GenerationWriteError::Other(Box::new(e)))? {
    let client = gcs_client().await.map_err(|e| GenerationWriteError::Other(Box::new(e)))?;
    // Generation 0 only matches when there is no live object.
    client.write_if_generation(&path, contents, expected.unwrap_or(0)).await
  } else {
    // Local file: no precondition enforcement. Single-replica deployment plus
    // the in-process register lock makes this safe within the server; CLI vs
    // server races on local filesystem are the user's problem.
    tokio::fs::write(filename, contents)
      .await
      .map_err(|e| GenerationWriteError::Other(Box::new(e)))?;
    Ok(0)
  }
}

/// Write bytes to a file on the local filesystem or to a GCS object.
///
/// Mirrors the behavior of [`read_local_or_cloud_file`]: if the path begins
/// with `gs://` it's uploaded to GCS, otherwise it's written to disk.
/// Existing files / objects are overwritten unconditionally — caller is
/// responsible for any "are you sure" / ownership checks.
///
/// # Errors
/// Returns an error if the local file cannot be written or if the GCS upload fails.
pub async fn write_local_or_cloud_file(filename: &str, contents: Vec<u8>) -> Result<(), Box<dyn std::error::Error>> {
  debug!("(write_local_or_cloud_file) Writing {} bytes to {filename}", contents.len());
  if let Some(path) = GcsPath::parse(filename)? {
    gcs_client().await?.write(&path, contents).await?;
    Ok(())
  } else {
    tokio::fs::write(filename, contents).await?;
    Ok(())
  }
}

/// List the files in a directory.  The directory can be local or on Google cloud storage (encoded in filename)
///
/// # Errors
/// If the directory cannot be read or if GCS cannot be reached (depending on url of file)
///
pub async fn list_local_or_cloud_dir(dir: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
  Ok(
    list_local_or_cloud_dir_with_timestamps(dir)
      .await?
      .into_iter()
      .map(|(name, _)| name)
      .collect(),
  )
}

/// List the files in a directory along with each file's last-modified time.
///
/// The GCS listing already carries every object's `updated` field, so pairing
/// the two here costs one request for the whole directory. That is what lets
/// [`get_local_or_cloud_dir_fingerprint`] poll without a `get_object` per file.
///
/// `None` for a timestamp means the backing store did not report one; it is not
/// an error.
///
/// # Errors
/// If the directory cannot be read or if GCS cannot be reached (depending on url of file)
async fn list_local_or_cloud_dir_with_timestamps(
  dir: &str,
) -> Result<Vec<(String, Option<i64>)>, Box<dyn std::error::Error>> {
  if let Some(rest) = dir.strip_prefix("gs://") {
    // Only the bucket counts: every object in it is listed.
    let bucket = rest.split_once('/').map_or(rest, |(bucket, _)| bucket);
    Ok(gcs_client().await?.list(&gcs_bucket_name(bucket)).await?)
  } else {
    // List the files locally
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
      let entry = entry?;
      // Stat through the path rather than the `DirEntry` so symlinked files are
      // followed, matching what `Path::is_file` used to do here.
      let metadata = std::fs::metadata(entry.path())?;
      if metadata.is_file() {
        files.push((entry.file_name().to_string_lossy().into_owned(), file_modified_unix(&metadata)));
      }
    }
    Ok(files)
  }
}

/// Last-modified time of a local file as a Unix timestamp, or `None` if the
/// platform does not report one (or it predates the epoch / overflows `i64`).
fn file_modified_unix(metadata: &std::fs::Metadata) -> Option<i64> {
  metadata
    .modified()
    .ok()
    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
    .and_then(|d| i64::try_from(d.as_secs()).ok())
}

/// Get the last modified timestamp for a file, supporting both local files and Google Cloud Storage files.
/// Google Cloud Storage files are denoted by starting with "gs://" similar to `read_local_or_cloud_file`.
///
/// # Arguments
/// * `filename` - The path to the file. Local paths are used as-is, GCS paths should start with "gs://"
///
/// # Returns
/// The last modified timestamp as a Unix timestamp (seconds since epoch), or `None` if the timestamp is not available
///
/// # Errors
/// Returns `Err` if the file cannot be accessed or if GCS cannot be reached (depending on the file URL)
///
/// # Examples
///
/// ```rust,no_run
/// use callisto::get_file_last_modified_timestamp;
///
/// #[tokio::main]
/// async fn main() -> Result<(), Box<dyn std::error::Error>> {
///     // Get timestamp for a local file
///     let local_timestamp = get_file_last_modified_timestamp("./config/settings.json").await?;
///     if let Some(timestamp) = local_timestamp {
///         println!("Local file last modified: {}", timestamp);
///     }
///
///     // Get timestamp for a Google Cloud Storage file
///     let gcs_timestamp = get_file_last_modified_timestamp("gs://my-bucket/config/settings.json").await?;
///     if let Some(timestamp) = gcs_timestamp {
///         println!("GCS file last modified: {}", timestamp);
///     }
///
///     Ok(())
/// }
/// ```
pub async fn get_file_last_modified_timestamp(filename: &str) -> Result<Option<i64>, Box<dyn std::error::Error>> {
  if let Some(path) = GcsPath::parse(filename)? {
    Ok(gcs_client().await?.last_modified(&path).await?)
  } else {
    // Get the file metadata locally
    let metadata = std::fs::metadata(filename)?;
    let modified_time = metadata.modified()?;

    // Convert SystemTime to Unix timestamp
    let duration_since_epoch = modified_time.duration_since(std::time::UNIX_EPOCH)?;
    #[allow(clippy::cast_possible_wrap)]
    Ok(Some(duration_since_epoch.as_secs() as i64))
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use google_cloud_auth::credentials::{
    AccessToken, AccessTokenCredentialsProvider, CacheableResource, CredentialsProvider, EntityTag,
  };

  #[test]
  fn test_replace_scenarios_updates_snapshot() {
    replace_scenarios(vec![(
      "scenario-a".to_string(),
      MetaData {
        name: "Scenario A".to_string(),
        description: "first".to_string(),
        owner: "test-user".to_string(),
        ..MetaData::default()
      },
    )]);
    assert_eq!(get_scenarios_snapshot().len(), 1);

    replace_scenarios(vec![(
      "scenario-b".to_string(),
      MetaData {
        name: "Scenario B".to_string(),
        description: "second".to_string(),
        owner: "test-user".to_string(),
        ..MetaData::default()
      },
    )]);

    let scenarios = get_scenarios_snapshot();
    assert_eq!(scenarios.len(), 1);
    assert_eq!(scenarios[0].0, "scenario-b");
    assert_eq!(scenarios[0].1.name, "Scenario B");
  }

  #[test]
  fn gcs_path_takes_only_a_bucket_and_an_object() {
    let path = GcsPath::parse("gs://some-bucket/dir/file.json").unwrap().unwrap();
    assert_eq!(path.bucket, "projects/_/buckets/some-bucket");
    assert_eq!(path.object, "dir/file.json");
    assert!(GcsPath::parse("./scenarios/file.json").unwrap().is_none());
    for bad in ["gs://", "gs://some-bucket", "gs://some-bucket/", "gs:///file.json"] {
      assert!(GcsPath::parse(bad).is_err(), "{bad} was taken");
    }
  }

  /// Credentials that sign nothing, for a server that doesn't check.
  #[derive(Debug)]
  pub(crate) struct NoSignIn;

  #[allow(clippy::unused_async_trait_impl)]
  impl CredentialsProvider for NoSignIn {
    async fn headers(&self, _: http::Extensions) -> Result<CacheableResource<http::HeaderMap>, CredentialsError> {
      Ok(CacheableResource::New {
        entity_tag: EntityTag::new(),
        data: http::HeaderMap::new(),
      })
    }

    async fn universe_domain(&self) -> Option<String> {
      None
    }
  }

  #[allow(clippy::unused_async_trait_impl)]
  impl AccessTokenCredentialsProvider for NoSignIn {
    async fn access_token(&self) -> Result<AccessToken, CredentialsError> {
      Ok(AccessToken { token: String::new() })
    }
  }

  #[tokio::test(start_paused = true)]
  async fn a_google_token_that_never_comes_needs_new_credentials() {
    /// Credentials whose request for a token is never answered.
    #[derive(Debug)]
    struct Silent;

    #[allow(clippy::unused_async_trait_impl)]
    impl CredentialsProvider for Silent {
      async fn headers(&self, _: http::Extensions) -> Result<CacheableResource<http::HeaderMap>, CredentialsError> {
        std::future::pending().await
      }

      async fn universe_domain(&self) -> Option<String> {
        None
      }
    }

    impl AccessTokenCredentialsProvider for Silent {
      async fn access_token(&self) -> Result<AccessToken, CredentialsError> {
        std::future::pending().await
      }
    }

    let error = google_access_token(&Silent.into()).await.unwrap_err();
    assert!(error.needs_new_credentials(), "{error}");
    assert_eq!(google_access_token(&NoSignIn.into()).await.unwrap(), "");
  }

  #[tokio::test]
  async fn test_get_file_last_modified_timestamp_local() {
    // Test with a local file that should exist (Cargo.toml)
    let result = get_file_last_modified_timestamp("Cargo.toml").await;
    assert!(result.is_ok());
    let timestamp = result.unwrap();
    assert!(timestamp.is_some());
    assert!(timestamp.unwrap() > 0);
  }

  #[tokio::test]
  async fn test_get_file_last_modified_timestamp_nonexistent() {
    // Test with a file that doesn't exist
    let result = get_file_last_modified_timestamp("nonexistent_file.txt").await;
    assert!(result.is_err());
  }

  #[test]
  fn test_extract_scenario_owner_well_formed() {
    let json = br#"{"metadata":{"name":"S","description":"","owner":"alice@example.com"},"ships":[]}"#;
    assert_eq!(extract_scenario_owner(json), "alice@example.com");
  }

  #[test]
  fn test_extract_scenario_owner_missing_owner_field() {
    let json = br#"{"metadata":{"name":"S","description":""},"ships":[]}"#;
    assert_eq!(extract_scenario_owner(json), "");
  }

  #[test]
  fn test_extract_scenario_owner_missing_metadata_block() {
    let json = br#"{"ships":[]}"#;
    assert_eq!(extract_scenario_owner(json), "");
  }

  #[test]
  fn test_extract_scenario_owner_malformed_json() {
    let json = b"not even json";
    assert_eq!(extract_scenario_owner(json), "");
  }

  /// Scratch directory helper for the directory-listing tests. Returns a fresh
  /// empty directory that the caller is responsible for removing.
  fn make_scratch_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .expect("clock before epoch")
      .as_nanos();
    let dir = std::env::temp_dir().join(format!("callisto_{tag}_{nanos}"));
    std::fs::create_dir_all(&dir).expect("unable to create scratch dir");
    dir
  }

  /// The fingerprint is sorted by name and carries a timestamp per file. It is
  /// polled every reload tick, so it must be cheap AND stable: two calls with
  /// nothing touched have to compare equal or the watcher reloads forever.
  #[tokio::test]
  async fn test_dir_fingerprint_is_sorted_and_stable() {
    let dir = make_scratch_dir("fingerprint");
    for name in ["c.json", "a.json", "b.json"] {
      std::fs::write(dir.join(name), b"{}").expect("unable to write scratch file");
    }
    // A subdirectory must not appear: only files are fingerprinted.
    std::fs::create_dir(dir.join("nested")).expect("unable to create nested dir");

    let dir_str = dir.to_str().expect("non-utf8 scratch path");
    let fingerprint = get_local_or_cloud_dir_fingerprint(dir_str).await.unwrap();

    let names: Vec<&str> = fingerprint.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, vec!["a.json", "b.json", "c.json"], "Fingerprint must be name-sorted");
    assert!(
      fingerprint.iter().all(|(_, ts)| ts.is_some()),
      "Local files must report a last-modified timestamp"
    );

    let again = get_local_or_cloud_dir_fingerprint(dir_str).await.unwrap();
    assert_eq!(fingerprint, again, "An untouched directory must fingerprint identically");

    std::fs::remove_dir_all(&dir).ok();
  }

  /// A changed file must change the fingerprint, otherwise nothing ever reloads.
  #[tokio::test]
  async fn test_dir_fingerprint_changes_when_a_file_is_touched() {
    let dir = make_scratch_dir("fingerprint_touch");
    let file = dir.join("a.json");
    std::fs::write(&file, b"{}").expect("unable to write scratch file");
    let dir_str = dir.to_str().expect("non-utf8 scratch path");

    let before = get_local_or_cloud_dir_fingerprint(dir_str).await.unwrap();

    // Timestamps are whole seconds, so set the mtime explicitly rather than
    // rewriting and hoping the clock ticked.
    let bumped = std::time::SystemTime::now() + std::time::Duration::from_secs(120);
    std::fs::File::options()
      .write(true)
      .open(&file)
      .expect("unable to open scratch file")
      .set_modified(bumped)
      .expect("unable to set mtime");

    let after = get_local_or_cloud_dir_fingerprint(dir_str).await.unwrap();
    assert_ne!(before, after, "A touched file must change the directory fingerprint");

    std::fs::remove_dir_all(&dir).ok();
  }

  /// `list_local_or_cloud_dir` is now a projection of the timestamped listing.
  /// It must still return bare file names, and still skip directories.
  #[tokio::test]
  async fn test_list_local_dir_returns_file_names_only() {
    let dir = make_scratch_dir("listdir");
    std::fs::write(dir.join("only.json"), b"{}").expect("unable to write scratch file");
    std::fs::create_dir(dir.join("nested")).expect("unable to create nested dir");

    let files = list_local_or_cloud_dir(dir.to_str().expect("non-utf8 scratch path"))
      .await
      .unwrap();
    assert_eq!(files, vec!["only.json".to_string()]);

    std::fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn test_replace_and_get_scenario_failures() {
    replace_scenario_failures(vec![ScenarioFailure {
      filename: "Broken.json".to_string(),
      owner: "alice@example.com".to_string(),
      error: "missing design".to_string(),
    }]);
    let snap = get_scenario_failures_snapshot();
    assert_eq!(snap.len(), 1);
    assert_eq!(snap[0].filename, "Broken.json");

    replace_scenario_failures(Vec::new());
    assert_eq!(get_scenario_failures_snapshot().len(), 0);
  }
}
