//! Reading and writing files in Google Cloud Storage, through one client that the whole process shares.
//!
//! Only the running server does this, so the module is part of the `server` feature. `gcs_absent.rs` takes its place in a
//! build without it.

use futures::future::BoxFuture;
use futures::FutureExt;
use google_cloud_auth::credentials::{AccessTokenCredentials, Builder as CredentialsBuilder};
use google_cloud_gax::paginator::ItemPaginator;
use google_cloud_gax::retry_policy::RetryPolicyExt;
use google_cloud_storage::client::{Storage, StorageControl};
use google_cloud_storage::read_resume_policy::{ReadResumePolicyExt, Recommended};
use google_cloud_storage::retry_policy::RetryableErrors;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use std::time::Duration;

use crate::{google_access_token, warn, GcsPath, GenerationWriteError, GoogleTokenError, GOOGLE_SIGN_IN_TIMEOUT};

/// The HTTP status of a read of an object that doesn't exist.
const HTTP_NOT_FOUND: u16 = 404;
/// The HTTP status of a write whose generation condition didn't hold.
const HTTP_PRECONDITION_FAILED: u16 = 412;

/// The type we store with every object, since our files are read back as plain bytes.
const GCS_CONTENT_TYPE: &str = "application/octet-stream";

/// How many times a request to GCS is tried, and for how long altogether. The library's own limit is five minutes,
/// too long for a player waiting to register or for the reload watcher.
const GCS_ATTEMPTS: u32 = 3;
const GCS_TIME_LIMIT: Duration = Duration::from_secs(30);
/// How long reads and writes wait for a connection, and then for the next bytes of an answer. The limit above only
/// decides whether to try again, so without these two a request that stalls would never end.
const GCS_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const GCS_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// A request to GCS under way.
pub(crate) type GcsFuture<'a, T> = BoxFuture<'a, google_cloud_storage::Result<T>>;

/// The two halves of Google's storage library.
///
/// The methods return boxed futures for two reasons. The library's requests for reading and writing are tens of
/// kilobytes as futures, which would otherwise be part of the future of everything that calls them. And Rust compiles an
/// `async fn` in each crate that uses it, but a boxed future only here. Without the boxes, the server's program and its
/// tests each compile Google's library again.
#[derive(Clone)]
pub(crate) struct GcsClient {
  /// What both halves sign in with. Kept so that [`gcs_client`] can tell when they no longer work.
  credentials: AccessTokenCredentials,
  /// Reads and writes what objects hold.
  storage: Storage,
  /// Lists objects and describes them.
  control: StorageControl,
}

impl GcsClient {
  /// Build both halves on one set of credentials.
  ///
  /// # Returns
  /// A client whose credentials have already given out a token.
  ///
  /// # Errors
  /// Returns an error if there are no usable credentials, or a client can't be built.
  fn new() -> BoxFuture<'static, Result<Self, std::io::Error>> {
    async move {
      let sign_in_error = |e: &dyn std::fmt::Display| {
        std::io::Error::other(format!(
          "Error {e} authenticating with GCS. Did you do `gcloud auth application-default login` before running?"
        ))
      };
      let credentials = CredentialsBuilder::default()
        .build_access_token_credentials()
        .map_err(|e| sign_in_error(&e))?;
      // Building the credentials does not check them. Fetching a token does, and the credentials keep it for the first
      // requests.
      google_access_token(&credentials).await.map_err(|e| sign_in_error(&e))?;

      // Building the client asks Google one more question about the credentials.
      tokio::time::timeout(GOOGLE_SIGN_IN_TIMEOUT, Self::with_endpoint(credentials, None))
        .await
        .map_err(|_| sign_in_error(&GoogleTokenError::TimedOut))?
    }
    .boxed()
  }

  /// Build both halves with our retry and time limits.
  ///
  /// # Arguments
  /// * `credentials` - What to sign in with.
  /// * `endpoint` - The URL of the server to use instead of Google's, for tests.
  ///
  /// # Returns
  /// The client. Nothing has been sent yet.
  ///
  /// # Errors
  /// Returns an error if a client can't be built.
  async fn with_endpoint(credentials: AccessTokenCredentials, endpoint: Option<&str>) -> Result<Self, std::io::Error> {
    let retry_policy = || RetryableErrors.with_attempt_limit(GCS_ATTEMPTS).with_time_limit(GCS_TIME_LIMIT);
    let mut storage = Storage::builder()
      .with_credentials(credentials.clone())
      .with_retry_policy(retry_policy())
      .with_read_resume_policy(Recommended.with_attempt_limit(GCS_ATTEMPTS))
      .with_connect_timeout(GCS_CONNECT_TIMEOUT)
      .with_read_timeout(GCS_READ_TIMEOUT);
    let mut control = StorageControl::builder()
      .with_credentials(credentials.clone())
      .with_retry_policy(retry_policy());
    if let Some(endpoint) = endpoint {
      storage = storage.with_endpoint(endpoint);
      control = control.with_endpoint(endpoint);
    }
    Ok(GcsClient {
      credentials,
      storage: storage.build().await.map_err(std::io::Error::other)?,
      control: control.build().await.map_err(std::io::Error::other)?,
    })
  }

  /// Read a whole object.
  ///
  /// # Arguments
  /// * `path` - The object to read.
  ///
  /// # Returns
  /// The object's contents, and the generation they belong to.
  ///
  /// # Errors
  /// Returns an error if the object doesn't exist or GCS can't be reached.
  pub(crate) fn read<'a>(&'a self, path: &'a GcsPath<'a>) -> GcsFuture<'a, (Vec<u8>, i64)> {
    async move {
      // An object stored compressed is read as what was compressed.
      let request = self
        .storage
        .read_object(&path.bucket, path.object)
        .with_automatic_decompression(true);
      let mut response = request.send().await?;
      let generation = response.object().generation;
      let mut contents = Vec::new();
      while let Some(chunk) = response.next().await {
        contents.extend_from_slice(&chunk?);
      }
      Ok((contents, generation))
    }
    .boxed()
  }

  /// Read a whole object that may not exist.
  ///
  /// # Arguments
  /// * `path` - The object to read.
  ///
  /// # Returns
  /// The object's contents and the generation they belong to, or `None` if there is no such object.
  ///
  /// # Errors
  /// Returns an error if GCS can't be reached.
  pub(crate) fn read_if_present<'a>(&'a self, path: &'a GcsPath<'a>) -> GcsFuture<'a, Option<(Vec<u8>, i64)>> {
    async move {
      match self.read(path).await {
        Ok(found) => Ok(Some(found)),
        Err(e) if e.http_status_code() == Some(HTTP_NOT_FOUND) => Ok(None),
        Err(e) => Err(e),
      }
    }
    .boxed()
  }

  /// Write a whole object, replacing any there is.
  ///
  /// # Arguments
  /// * `path` - The object to write.
  /// * `contents` - What it should hold.
  ///
  /// # Errors
  /// Returns an error if GCS can't be reached or refuses the write.
  pub(crate) fn write<'a>(&'a self, path: &'a GcsPath<'a>, contents: Vec<u8>) -> GcsFuture<'a, ()> {
    async move {
      let request = self
        .storage
        .write_object(&path.bucket, path.object, bytes::Bytes::from(contents))
        .set_content_type(GCS_CONTENT_TYPE);
      Box::pin(request.send_buffered()).await?;
      Ok(())
    }
    .boxed()
  }

  /// Write a whole object only if its live generation is `expected`.
  ///
  /// # Arguments
  /// * `path` - The object to write.
  /// * `contents` - What it should hold.
  /// * `expected` - The generation to replace. 0 means that there must be no live object.
  ///
  /// # Returns
  /// The generation of the object written.
  ///
  /// # Errors
  /// Returns `GenerationWriteError::PreconditionFailed` if another generation is live, and
  /// `GenerationWriteError::Other` for any other failure.
  pub(crate) fn write_if_generation<'a>(
    &'a self, path: &'a GcsPath<'a>, contents: Vec<u8>, expected: i64,
  ) -> BoxFuture<'a, Result<i64, GenerationWriteError>> {
    async move {
      let request = self
        .storage
        .write_object(&path.bucket, path.object, bytes::Bytes::from(contents))
        .set_content_type(GCS_CONTENT_TYPE)
        .set_if_generation_match(expected)
        // A second try after a lost answer could be refused because of our own first write, which would look like someone
        // else's. So the caller, who re-reads, decides about trying again.
        .with_idempotency(false);
      Box::pin(request.send_buffered())
        .await
        .map(|object| object.generation)
        .map_err(|e| {
          if e.http_status_code() == Some(HTTP_PRECONDITION_FAILED) {
            GenerationWriteError::PreconditionFailed
          } else {
            GenerationWriteError::Other(Box::new(e))
          }
        })
    }
    .boxed()
  }

  /// List every object in a bucket with the time it was last changed.
  ///
  /// # Arguments
  /// * `bucket` - The bucket's full name, as in `GcsPath`.
  ///
  /// # Returns
  /// Each object's name and the time in Unix seconds.
  ///
  /// # Errors
  /// Returns an error if the bucket doesn't exist or GCS can't be reached.
  pub(crate) fn list<'a>(&'a self, bucket: &'a str) -> GcsFuture<'a, Vec<(String, Option<i64>)>> {
    async move {
      let mut objects = self.control.list_objects().set_parent(bucket).by_item();
      let mut listing = Vec::new();
      while let Some(object) = objects.next().await {
        let object = object?;
        listing.push((object.name, object.update_time.map(|time| time.seconds())));
      }
      Ok(listing)
    }
    .boxed()
  }

  /// The time an object was last changed.
  ///
  /// # Arguments
  /// * `path` - The object to look at.
  ///
  /// # Returns
  /// The time in Unix seconds, or `None` if GCS doesn't give one.
  ///
  /// # Errors
  /// Returns an error if the object doesn't exist or GCS can't be reached.
  pub(crate) fn last_modified<'a>(&'a self, path: &'a GcsPath<'a>) -> GcsFuture<'a, Option<i64>> {
    async move {
      let object = self
        .control
        .get_object()
        .set_bucket(&path.bucket)
        .set_object(path.object)
        .send()
        .await?;
      Ok(object.update_time.map(|time| time.seconds()))
    }
    .boxed()
  }
}

/// Process-wide GCS client, built once and shared by every caller.
///
/// Constructing a client fetches an OAuth token, on Cloud Run from the instance
/// metadata server at 169.254.169.254. Building one per operation is what made
/// loading a directory of designs a burst of simultaneous token requests - one
/// per file - which the metadata server refuses under load. At 19 designs that
/// failed intermittently; at 79 it failed for roughly half of them on every
/// attempt.
///
/// A `tokio::sync::OnceCell` is used rather than `once_cell::sync::OnceCell`
/// because initialisation is async, and specifically for its failure
/// semantics: see [`gcs_client`]. The lock around it is only held to copy or
/// replace the cell, never while a client is being built.
static GCS_CLIENT: LazyLock<RwLock<Arc<tokio::sync::OnceCell<GcsClient>>>> = LazyLock::new(RwLock::default);

/// Force the shared GCS client to be built now, rather than on first use.
///
/// Called at startup so the token fetch happens once, up front, while the
/// instance still has its startup CPU boost - instead of racing a directory
/// load. Safe to call more than once; after the first success it is a no-op.
///
/// Only worth calling when a `gs://` path is actually configured. Local
/// scenario/design directories never touch GCS, and building a client without
/// credentials would fail for no reason.
///
/// # Errors
/// Returns an error if the client cannot be built or authenticated. Nothing is
/// cached on failure, so a later call - or the lazy path - will retry.
pub async fn ensure_gcs_client() -> Result<(), Box<dyn std::error::Error>> {
  gcs_client().await?;
  Ok(())
}

/// Return the shared GCS client, building and authenticating it on first use.
///
/// Recovery from a failed build is the point of `get_or_try_init`:
///
/// - On error **nothing is cached**. The cell stays empty and the very next
///   caller retries. A transient metadata-server failure at startup therefore
///   cannot poison the process, which a plain `OnceCell` holding a
///   `Result` would do.
/// - Concurrent callers do not each attempt initialisation. The first one runs
///   it while the rest await the same attempt, so N concurrent file reads
///   produce **one** token request rather than N. That is what removes the
///   thundering herd, independent of any caching benefit.
/// - On success the client is reused, and refreshes its own expiring tokens.
/// - Once a refresh is refused outright or gets no answer, the library's
///   credentials never ask again. Such a client is replaced by a new one, which
///   does.
///
/// # Returns
/// The client. Copies of it share their connections and tokens.
///
/// # Errors
/// Returns an error if a client is needed and can't be built or authenticated.
pub(crate) async fn gcs_client() -> Result<GcsClient, std::io::Error> {
  let cell = GCS_CLIENT.read().unwrap_or_else(PoisonError::into_inner).clone();
  let client = cell.get_or_try_init(GcsClient::new).await?;
  match google_access_token(&client.credentials).await {
    Err(e) if e.needs_new_credentials() => {
      warn!("(gcs_client) Google didn't renew our token, so signing in again: {e}");
    }
    _ => return Ok(client.clone()),
  }

  let cell = {
    let mut shared = GCS_CLIENT.write().unwrap_or_else(PoisonError::into_inner);
    // Another caller may have replaced the client already.
    if Arc::ptr_eq(&shared, &cell) {
      *shared = Arc::default();
    }
    shared.clone()
  };
  cell.get_or_try_init(GcsClient::new).await.cloned()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::tests::NoSignIn;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};

  /// Answers one storage request with `status`, `headers` and `body`, and gives back the client's result and the
  /// first line of its request.
  async fn answer_storage_request<T>(
    status: &str, headers: &str, body: &str, request: impl AsyncFnOnce(GcsClient) -> T,
  ) -> (T, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let client = GcsClient::with_endpoint(NoSignIn.into(), Some(&endpoint)).await.unwrap();
    let answer = format!(
      "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{body}",
      body.len()
    );
    let serve = async {
      let (mut socket, _) = listener.accept().await.unwrap();
      let mut received = Vec::new();
      // An upload comes in chunks, of which the last is empty. A read ends with the blank line after its headers.
      while !(received.ends_with(b"\r\n0\r\n\r\n") || received.starts_with(b"GET") && received.ends_with(b"\r\n\r\n")) {
        assert!(socket.read_buf(&mut received).await.unwrap() > 0, "the request was cut off");
      }
      socket.write_all(answer.as_bytes()).await.unwrap();
      String::from_utf8_lossy(&received).lines().next().unwrap().to_string()
    };
    tokio::join!(request(client), serve)
  }

  #[tokio::test]
  async fn gcs_conditional_write_tells_a_conflict_from_other_failures() {
    let write = async |client: GcsClient| {
      let path = GcsPath::parse("gs://some-bucket/file.json").unwrap().unwrap();
      client.write_if_generation(&path, b"{}".to_vec(), 7).await
    };

    let written = r#"{"name":"file.json","bucket":"some-bucket","generation":"8"}"#;
    let (result, request) =
      answer_storage_request("200 OK", "content-type: application/json\r\n", written, write).await;
    assert_eq!(result.unwrap(), 8);
    assert!(request.contains("ifGenerationMatch=7"), "{request}");

    let (result, _) = answer_storage_request("412 Precondition Failed", "", "", write).await;
    assert!(matches!(result, Err(GenerationWriteError::PreconditionFailed)));

    // The server gives only one answer, so a second try would hang here.
    let (result, _) = answer_storage_request("503 Service Unavailable", "", "", write).await;
    assert!(matches!(result, Err(GenerationWriteError::Other(_))));
  }

  #[tokio::test]
  async fn gcs_read_gives_the_contents_with_their_generation() {
    let read = async |client: GcsClient| {
      let path = GcsPath::parse("gs://some-bucket/file.json").unwrap().unwrap();
      client.read(&path).await
    };

    let headers = "x-goog-generation: 8\r\nx-goog-metageneration: 1\r\nx-goog-stored-content-length: 2\r\n";
    let (result, _) = answer_storage_request("200 OK", headers, "{}", read).await;
    assert_eq!(result.unwrap(), (b"{}".to_vec(), 8));

    let (result, _) = answer_storage_request("404 Not Found", "", "", read).await;
    assert_eq!(result.unwrap_err().http_status_code(), Some(HTTP_NOT_FOUND));
  }

  #[tokio::test]
  async fn gcs_read_gives_up_on_answers_that_break_off() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let client = GcsClient::with_endpoint(NoSignIn.into(), Some(&endpoint)).await.unwrap();
    let requests = std::sync::atomic::AtomicU32::new(0);
    let serve = async {
      loop {
        let (mut socket, _) = listener.accept().await.unwrap();
        let count = requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        assert!(count < 20, "the client doesn't stop asking");
        let _ = socket.read(&mut [0; 4096]).await;
        let headers = "x-goog-generation: 8\r\nx-goog-metageneration: 1\r\nx-goog-stored-content-length: 100";
        let answer = format!("HTTP/1.1 200 OK\r\ncontent-length: 100\r\nconnection: close\r\n{headers}\r\n\r\n{{");
        socket.write_all(answer.as_bytes()).await.unwrap();
      }
    };
    let path = GcsPath::parse("gs://some-bucket/file.json").unwrap().unwrap();
    tokio::select! {
      result = client.read(&path) => assert!(result.is_err()),
      () = serve => {}
    }
  }

  /// Pins the failure semantics [`gcs_client`] depends on.
  ///
  /// The shared GCS client must not cache a failed build: a transient
  /// metadata-server error at startup would otherwise poison the process for
  /// its whole life. `tokio::sync::OnceCell::get_or_try_init` gives us that -
  /// on `Err` nothing is stored and the next caller retries. This test exists
  /// so that swapping in a plain `OnceCell`, or caching a `Result`, fails
  /// loudly rather than silently reintroducing the bug.
  #[tokio::test]
  async fn once_cell_does_not_cache_initialisation_failures() {
    let cell: tokio::sync::OnceCell<u32> = tokio::sync::OnceCell::const_new();
    let attempts = std::sync::atomic::AtomicU32::new(0);

    let init = || async {
      let n = attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
      if n < 3 {
        Err("metadata server unavailable")
      } else {
        Ok(n)
      }
    };

    assert!(cell.get_or_try_init(init).await.is_err(), "first attempt should fail");
    assert!(cell.get().is_none(), "a failed attempt must not be cached");
    assert!(cell.get_or_try_init(init).await.is_err(), "second attempt should fail");
    assert_eq!(*cell.get_or_try_init(init).await.unwrap(), 3, "third attempt should succeed");
    assert_eq!(*cell.get_or_try_init(init).await.unwrap(), 3, "success must now be cached");
    assert_eq!(
      attempts.load(std::sync::atomic::Ordering::SeqCst),
      3,
      "once initialised, no further attempts should be made"
    );
  }

  /// Concurrent callers must share a single initialisation rather than each
  /// starting their own. This is what collapses an N-file directory load into
  /// one token request instead of N, which is the actual fix for the metadata
  /// server refusing a burst of simultaneous requests.
  #[tokio::test]
  async fn once_cell_initialises_once_under_concurrency() {
    let cell: std::sync::Arc<tokio::sync::OnceCell<u32>> = std::sync::Arc::new(tokio::sync::OnceCell::const_new());
    let attempts = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));

    let mut handles = Vec::new();
    for _ in 0..64 {
      let cell = cell.clone();
      let attempts = attempts.clone();
      handles.push(tokio::spawn(async move {
        *cell
          .get_or_init(|| async {
            attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            7_u32
          })
          .await
      }));
    }
    for h in handles {
      assert_eq!(h.await.unwrap(), 7);
    }
    assert_eq!(
      attempts.load(std::sync::atomic::Ordering::SeqCst),
      1,
      "64 concurrent callers must produce exactly one initialisation"
    );
  }
}
