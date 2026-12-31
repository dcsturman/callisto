// Tests are exempt from these rules: see docs/code_review_guide.md.
#![allow(
  clippy::unwrap_used,
  clippy::expect_used,
  clippy::wildcard_enum_match_arm,
  clippy::iter_over_hash_type,
  clippy::clone_on_ref_ptr,
  clippy::redundant_clone,
  clippy::panic,
  clippy::unreachable,
  clippy::string_slice
)]
// `test_log::test` puts a line that starts the log ahead of a test's own body, so Clippy takes the items at the
// top of the body to come after a statement.  It also makes Clippy count the lines of long tests.
#![allow(clippy::items_after_statements, clippy::too_many_lines)]

/*!
 * Test the web server functionality provided in main.rs as a set of integration tests.
 * Each test spins up a running callisto server and issues http requests to it.
 * The goal here is not to exercise all the logic in the server, but rather to ensure that the server
 * is up and running and responds to requests.  We want to test all the message formats back and forth.
 * Testing the logic should be done in the unit tests for main.rs.
 */
extern crate callisto;
use std::env::var;
use std::fs;
use std::io;
use std::path::PathBuf;

use assert_json_diff::assert_json_eq;
use futures_util::{SinkExt, StreamExt};

/// An entities value as a client receives it, less what the server works out
/// for display as it sends it (the gravity on each ship, and where each will
/// be next turn): those have their own tests, and these compare game state.
fn sent_state<T: serde::Serialize>(entities: &T) -> serde_json::Value {
  let mut value = serde_json::to_value(entities).unwrap();
  if let Some(map) = value.as_object_mut() {
    map.remove("gravity");
    map.remove("next_turn");
    map.remove("collisions");
  }
  value
}

use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout, Duration};
use tokio_tungstenite::{
  connect_async,
  tungstenite::{Error, Result},
  MaybeTlsStream, WebSocketStream,
};

#[cfg(not(feature = "no_tls_upgrade"))]
use rustls::pki_types::{pem::PemObject, CertificateDer};
#[cfg(not(feature = "no_tls_upgrade"))]
use std::sync::Arc;
#[cfg(not(feature = "no_tls_upgrade"))]
use tokio_tungstenite::connect_async_tls_with_config;
#[cfg(not(feature = "no_tls_upgrade"))]
use tokio_tungstenite::Connector;

use serde_json::json;

use callisto::{debug, error};

use callisto::action::ShipAction;
use callisto::entity::{Entity, Vec3, DEFAULT_ACCEL_DURATION, DELTA_TIME_F64, G};
use callisto::payloads::{
  AddPlanetMsg, AddShipMsg, CourseOrder, CourseTarget, CreateScenarioMsg, EffectMsg, JoinScenarioMsg, LoginMsg,
  PlotCourseMsg, RequestMsg, ResponseMsg, SaveScenarioMsg, SetPilotActions, SetPlanMsg, TargetOverrides,
  EMPTY_FIRE_ACTIONS_MSG,
};

use callisto::crew::{Crew, Skills};

use cgmath::{assert_ulps_eq, Zero};

type MyWebSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const SERVER_ADDRESS: &str = "127.0.0.1";
/// The scenarios a test server offers unless a test gives it its own.
const FIXTURE_SCENARIOS: &str = "tests/scenarios";
const SERVER_PATH: &str = "target/debug/callisto";

/// A design's software, and what a fresh ship of it runs, for the ship JSON
/// these tests compare against. Read from the templates so a corrected
/// loadout does not break tests that are about the wire protocol.
fn software_of(design: &str) -> serde_json::Value {
  let templates = callisto::ship::get_ship_templates_snapshot();
  serde_json::to_value(&templates.get(design).unwrap().software).unwrap()
}

/// A design's ship fresh from the yard.
fn fresh(design: &str) -> callisto::ship::Ship {
  let templates = callisto::ship::get_ship_templates_snapshot();
  let template = templates.get(design).unwrap().clone();
  callisto::ship::Ship::new("probe".to_string(), Vec3::zero(), Vec3::zero(), &template, None, None)
}

/// What a design's stores hold fresh from the yard: what its mounts cannot.
fn magazine_of(design: &str) -> serde_json::Value {
  serde_json::to_value(fresh(design).magazine).unwrap()
}

/// What each of a design's mounts holds fresh from the yard.
fn loaded_of(design: &str) -> serde_json::Value {
  serde_json::to_value(&fresh(design).loaded).unwrap()
}

/// A default crew's gunnery: one unskilled gunner per mount, which is what a
/// ship nobody wrote a crew for sails with.
fn gunnery_of(design: &str) -> serde_json::Value {
  let templates = callisto::ship::get_ship_templates_snapshot();
  let mounts = templates.get(design).unwrap().weapons.len();
  serde_json::to_value(vec![0u8; mounts]).unwrap()
}

fn software_running_of(design: &str) -> serde_json::Value {
  let templates = callisto::ship::get_ship_templates_snapshot();
  let template = templates.get(design).unwrap().clone();
  let ship = callisto::ship::Ship::new(
    "probe".to_string(),
    cgmath::Zero::zero(),
    cgmath::Zero::zero(),
    &template,
    None,
    None,
  );
  serde_json::to_value(&ship.software_running).unwrap()
}

fn get_next_port() -> u16 {
  // Ask the OS for a free port rather than guessing one. Under nextest every
  // test is a process of its own, and a guessed port that two processes both
  // found free would be bound by only one of their servers -- the other test
  // then waited forever on a server that had already died. The OS hands out
  // ephemeral ports in rotation, so a port it just gave us is not given to
  // anyone else for a long while after we let it go.
  let listener = std::net::TcpListener::bind((SERVER_ADDRESS, 0)).expect("a free port");
  listener.local_addr().expect("the port we were given").port()
}

async fn spawn_server(
  port: u16, test_mode: bool, scenario_dir: Option<String>, design_dir: Option<String>, auto_kill: bool,
) -> Result<Child, io::Error> {
  spawn_server_full(port, test_mode, scenario_dir, design_dir, None, auto_kill, None).await
}

async fn spawn_server_full(
  port: u16, test_mode: bool, scenario_dir: Option<String>, design_dir: Option<String>, users_file: Option<String>,
  auto_kill: bool, ai_service: Option<&str>,
) -> Result<Child, io::Error> {
  let mut handle = Command::new(SERVER_PATH);
  let mut handle = handle
    .env("RUST_LOG", var("RUST_LOG").unwrap_or_else(|_| String::new()))
    .env("CALLISTO_SERVICE_TOKEN", TEST_SERVICE_TOKEN)
    .env("RUSTFLAGS", var("RUSTFLAGS").unwrap_or_else(|_| String::new()))
    .env("CARGO_LLVM_COV", var("CARGO_LLVM_COV").unwrap_or_else(|_| String::new()))
    .env(
      "CARGO_LLVM_COV_SHOW_ENV",
      var("CARGO_LLVM_COV_SHOW_ENV").unwrap_or_else(|_| String::new()),
    )
    .env(
      "CARGO_LLVM_COV_TARGET_DIR",
      var("CARGO_LLVM_COV_TARGET_DIR").unwrap_or_else(|_| String::new()),
    )
    .arg("-p")
    .arg(port.to_string())
    .kill_on_drop(auto_kill);
  if test_mode {
    handle = handle.arg("-t");
  }
  // Test servers read the fixtures, not the game's own scenarios: game
  // content changes, and loading all of it slowed every server's start.
  handle = handle
    .arg("--scenario-dir")
    .arg(scenario_dir.unwrap_or_else(|| FIXTURE_SCENARIOS.to_string()));
  if let Some(design_dir) = design_dir {
    handle = handle.arg("-d").arg(design_dir);
  }
  if let Some(users_file) = users_file {
    handle = handle.arg("-u").arg(users_file);
  }
  if let Some(ai_service) = ai_service {
    handle = handle.env("CALLISTO_AI_SERVICE", ai_service);
  }

  let mut handle = handle.spawn()?;
  let _ = pretty_env_logger::try_init();

  wait_for_port(port, &mut handle).await;

  Ok(handle)
}

/// Wait until the server is listening on `port`, or has exited, or
/// [`CONNECT_TIMEOUT`] passes. A fixed one-second sleep used to stand here,
/// and was most of every integration test's time: the server is usually up
/// in a fraction of that. A server that exits (a test of a bad start) is
/// returned at once rather than waited out; a server that never listens is
/// left for `open_socket` to fail on.
async fn wait_for_port(port: u16, handle: &mut Child) {
  let deadline = std::time::Instant::now() + CONNECT_TIMEOUT;
  while std::time::Instant::now() < deadline {
    if tokio::net::TcpStream::connect((SERVER_ADDRESS, port)).await.is_ok() {
      return;
    }
    if matches!(handle.try_wait(), Ok(Some(_))) {
      return;
    }
    sleep(CONNECT_RETRY_DELAY).await;
  }
}
/**
 * Spawns a callisto server and returns a handle to it.  Used across tests to get a server up and running.
 * @param port The port to run the server on.
 * @return A handle to the running server.  This is critical as otherwise with `kill_on_drop` the server will be killed before the tests complete.
 */
/// The shared secret every test server accepts for a service login.
const TEST_SERVICE_TOKEN: &str = "integration-service-token";

async fn spawn_test_server(port: u16) -> Result<Child, io::Error> {
  spawn_server(port, true, None, None, false).await
}

/// How long to keep retrying a connection before giving up on the server.
///
/// The server is a spawned child process, so it is not listening the instant
/// `spawn` returns. Running the suite in parallel starts a couple of dozen of
/// them at once, and under that load a fixed wait is a guess that is sometimes
/// wrong — which showed up as `ConnectionRefused` on whichever tests happened
/// to lose the race. Polling until the port answers makes the wait depend on
/// the machine rather than on a constant.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_RETRY_DELAY: Duration = Duration::from_millis(50);
/// Ceiling on a single connection attempt.
///
/// A server that accepts the TCP connection but never finishes the websocket
/// handshake leaves `connect_async` waiting indefinitely, so without this the
/// overall deadline below is never reached and the test hangs rather than
/// failing. Seen in practice: a parallel run wedged and left its servers behind.
const CONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);

/// Errors that mean "the server is not ready yet" rather than "the server said
/// no".
///
/// A child process comes up in stages: the port is refused until it binds, and
/// for a moment after that the listener exists but the accept loop does not yet
/// service it, which surfaces as a reset or an abort mid-handshake. All three
/// are worth waiting out. No test expects `open_socket` to fail — every call
/// site unwraps it — so retrying these cannot mask an expected failure, and a
/// server that never comes up still fails the test on the deadline.
fn is_not_ready_yet(e: &Error) -> bool {
  matches!(
    e,
    Error::Io(io)
      if matches!(
        io.kind(),
        io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
      )
  )
}

/// Connect to a test server, waiting for it to come up.
///
/// Retries only startup symptoms; any other error is a real one and is returned
/// immediately rather than retried into the timeout.
async fn open_socket(port: u16) -> Result<MyWebSocket, Box<Error>> {
  let deadline = std::time::Instant::now() + CONNECT_TIMEOUT;
  loop {
    match timeout(CONNECT_ATTEMPT_TIMEOUT, open_socket_once(port)).await {
      Ok(Ok(stream)) => return Ok(stream),
      Ok(Err(e)) => {
        if !is_not_ready_yet(&e) || std::time::Instant::now() >= deadline {
          return Err(e);
        }
      }
      Err(_elapsed) => {
        assert!(
          std::time::Instant::now() < deadline,
          "server on port {port} accepted connections but never completed a websocket handshake"
        );
      }
    }
    sleep(CONNECT_RETRY_DELAY).await;
  }
}

async fn open_socket_once(port: u16) -> Result<MyWebSocket, Box<Error>> {
  #[cfg(feature = "no_tls_upgrade")]
  {
    let socket_url = format!("ws://{SERVER_ADDRESS}:{port}/ws");
    debug!("(webservers.open_socket) Attempt to connect to WebSocket URL: {socket_url}");
    let (ws_stream, _) = connect_async(socket_url).await.map_err(Box::new)?;
    debug!("(webservers.open_socket) WebSocket stream established.");
    Ok(ws_stream)
  }
  #[cfg(not(feature = "no_tls_upgrade"))]
  {
    let rust_cert = CertificateDer::pem_file_iter("keys/rootCA.crt")
      .expect("Cannot open CA file")
      .map(|result| result.unwrap());
    let mut root_store = rustls::RootCertStore::empty();
    root_store.add_parsable_certificates(rust_cert);

    let config = rustls::client::ClientConfig::builder()
      .with_root_certificates(root_store)
      .with_no_client_auth();

    let connector = Connector::Rustls(Arc::new(config));

    let socket_url = format!("wss://{SERVER_ADDRESS}:{port}/");
    debug!("(webservers.open_socket) Attempt to connect to WebSocket URL: {socket_url}");

    // An error goes back to `open_socket`, which retries while the server
    // is still starting.
    let (ws_stream, _) = connect_async_tls_with_config(socket_url, None, false, Some(connector))
      .await
      .map_err(Box::new)?;

    debug!("(webservers.open_socket) WebSocket stream established.");
    Ok(ws_stream)
  }
}

#[allow(clippy::result_large_err)]
async fn rpc(stream: &mut MyWebSocket, request: RequestMsg) -> ResponseMsg {
  debug!("(webservers.rpc) Sending request: {request:?}");
  stream.send(serde_json::to_string(&request).unwrap().into()).await.unwrap();

  let reply = stream
    .next()
    .await
    .unwrap_or_else(|| panic!("No response from server for request: {request:?}."))
    .unwrap_or_else(|err| panic!("Receiving error from server {err:?} in response to request: {request:?}."));
  debug!("(webservers.rpc) Received response: {reply:?}");
  let body = serde_json::from_str::<ResponseMsg>(reply.to_text().unwrap()).unwrap();
  body
}

#[allow(clippy::result_large_err)]
async fn next_response_with_timeout(stream: &mut MyWebSocket, duration: Duration) -> ResponseMsg {
  let reply = timeout(duration, stream.next())
    .await
    .unwrap_or_else(|_| panic!("Timed out waiting for WebSocket response after {duration:?}."))
    .unwrap_or_else(|| panic!("WebSocket closed while waiting for response."))
    .unwrap_or_else(|err| panic!("Receiving error from server {err:?} while waiting for response."));
  serde_json::from_str::<ResponseMsg>(reply.to_text().unwrap()).unwrap()
}

fn setup_reloadable_test_files(port: u16) -> (PathBuf, String, String, String) {
  let root = std::env::temp_dir().join(format!("callisto_live_reload_{port}_{}", std::process::id()));
  let scenario_dir = root.join("scenarios");
  let design_dir = root.join("ship_templates");
  let added_scenario = "live_reload_scenario.json".to_string();

  if root.exists() {
    fs::remove_dir_all(&root).unwrap();
  }

  fs::create_dir_all(&scenario_dir).unwrap();
  fs::create_dir_all(&design_dir).unwrap();
  // Mirror the production layout: copy every per-design file from the
  // source ship_templates dir into the test temp dir.
  for entry in fs::read_dir("ship_templates").unwrap() {
    let entry = entry.unwrap();
    fs::copy(entry.path(), design_dir.join(entry.file_name())).unwrap();
  }
  fs::copy(
    "tests/scenarios/getting-around.json",
    scenario_dir.join("tutorial-1-getting-around.json"),
  )
  .unwrap();

  (
    root,
    scenario_dir.to_string_lossy().into_owned(),
    design_dir.to_string_lossy().into_owned(),
    added_scenario,
  )
}

fn append_test_design(design_dir: &str, design_name: &str) {
  // Pick any existing design as a starting point, copy it, rename, and
  // drop it into the dir as its own file. The watcher's directory
  // fingerprint changes when a file is added, triggering a reload.
  let dir = PathBuf::from(design_dir);
  let first = fs::read_dir(&dir)
    .unwrap()
    .next()
    .expect("(append_test_design) design dir is empty")
    .unwrap()
    .path();
  let contents = fs::read_to_string(&first).unwrap();
  let mut template = serde_json::from_str::<serde_json::Value>(&contents).unwrap();
  template["name"] = json!(design_name);
  let slug = design_name
    .to_lowercase()
    .chars()
    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
    .collect::<String>();
  let new_path = dir.join(format!("{slug}.json"));
  fs::write(new_path, serde_json::to_string_pretty(&template).unwrap()).unwrap();
}

fn add_test_scenario(scenario_dir: &str, scenario_name: &str) {
  fs::copy(
    "tests/scenarios/getting-around.json",
    PathBuf::from(scenario_dir).join(scenario_name),
  )
  .unwrap();
}

/**
 * Since we tend to get a lot of entity messages in reply to actions, this helper method
 * will drain away an extra entity response.
 */
async fn drain_entity_response(stream: &mut MyWebSocket) -> ResponseMsg {
  let Ok(reply) = stream.next().await.unwrap() else {
    panic!("Expected entity response.  Got error.");
  };
  let body = serde_json::from_str::<ResponseMsg>(reply.to_text().expect("Expected text response"))
    .expect("Failed to parse entity response");
  assert!(
    matches!(body, ResponseMsg::EntityResponse(_)),
    "Expected entity response: {body:?}"
  );

  body
}

/**
 * Drain all the messages the server sends on connect.  This right now is
 * 3 messages: templates, entities, and users.  See [`callisto:build_successful_auth_msgs`].
 */
async fn drain_initialization_messages(stream: &mut MyWebSocket) {
  let Ok(scenario_msg) = stream.next().await.unwrap() else {
    panic!("Expected scenario response.  Got error.");
  };

  assert!(
    matches!(
      serde_json::from_str::<ResponseMsg>(scenario_msg.to_text().unwrap()),
      Ok(ResponseMsg::Scenarios(_))
    ),
    "Expected scenario response, got {scenario_msg:?}."
  );
  debug!("(webservers.drain_initialization_messages) Drained scenario message.");

  let Ok(template_msg) = stream.next().await.unwrap() else {
    panic!("Expected template response.  Got error.");
  };
  assert!(
    matches!(
      serde_json::from_str::<ResponseMsg>(template_msg.to_text().unwrap()),
      Ok(ResponseMsg::DesignTemplateResponse(_))
    ),
    "Expected template response, got {template_msg:?}."
  );
  debug!("Drained template initialization message.");
}

/**
 * Drain all messages the server send post-creation/joining of a scenario.
 */
async fn drain_post_scenario_messages(stream: &mut MyWebSocket) {
  let Ok(mut entities_msg) = stream.next().await.unwrap() else {
    panic!("Expected entities response.  Got error.");
  };
  // Whether the game offers AI crews comes first; the tests that care ask
  // for it themselves.
  if matches!(
    serde_json::from_str::<ResponseMsg>(entities_msg.to_text().unwrap()),
    Ok(ResponseMsg::AiCrews(_))
  ) {
    let Ok(next) = stream.next().await.unwrap() else {
      panic!("Expected entities response.  Got error.");
    };
    entities_msg = next;
  }
  assert!(
    matches!(
      serde_json::from_str::<ResponseMsg>(entities_msg.to_text().unwrap()),
      Ok(ResponseMsg::EntityResponse(_))
    ),
    "Expected entities response, got {entities_msg:?}."
  );
  debug!("Drained entities initialization message.");

  let Ok(users_msg) = stream.next().await.unwrap() else {
    panic!("Expected users response.  Got error.");
  };
  assert!(
    matches!(
      serde_json::from_str::<ResponseMsg>(users_msg.to_text().unwrap()),
      Ok(ResponseMsg::Users(_))
    ),
    "Expected users response, got {users_msg:?}."
  );
  debug!("Drained users initialization message.");
}

/**
 * Send a quit message to cleanly end a test.
 */
async fn send_quit(stream: &mut MyWebSocket) {
  stream
    .send(serde_json::to_string(&RequestMsg::Quit).unwrap().into())
    .await
    .unwrap();

  stream.close(None).await.unwrap();
}

/**
 * Do authentication with the test server
 * Return the user name and the key from `SetCookie`
 * Also drain the initialization messages.
 */
async fn test_authenticate(stream: &mut MyWebSocket) -> Result<String, String> {
  let msg = RequestMsg::Login(LoginMsg {
    code: "test_code".to_string(),
  });

  let body = rpc(stream, msg).await;
  if let ResponseMsg::AuthResponse(auth_response) = body {
    drain_initialization_messages(stream).await;
    Ok(auth_response.email)
  } else {
    Err(format!("Expected auth response to login. Got {body:?}"))
  }
}

/// Create the test scenario, a blank one.
async fn test_create_scenario(stream: &mut MyWebSocket) -> Result<(), String> {
  let msg = RequestMsg::CreateScenario(CreateScenarioMsg {
    name: "test_scenario".to_string(),
    scenario: String::new(),
    ai_ships: None,
  });
  let body = rpc(stream, msg).await;

  // Only when creating scenarios, we get back a Scenarios message
  let Ok(scenario_msg) = stream.next().await.unwrap() else {
    panic!("Expected scenario response.  Got error.");
  };
  assert!(
    matches!(
      serde_json::from_str::<ResponseMsg>(scenario_msg.to_text().unwrap()),
      Ok(ResponseMsg::Scenarios(_))
    ),
    "Expected scenario response, got {scenario_msg:?}."
  );

  if let ResponseMsg::JoinedScenario(_) = body {
    drain_post_scenario_messages(stream).await;
    Ok(())
  } else {
    Err(format!("Expected simple message.  Got {body:?}"))
  }
}

async fn test_join_scenario(stream: &mut MyWebSocket) -> Result<(), String> {
  let msg = RequestMsg::JoinScenario(JoinScenarioMsg {
    scenario_name: "test_scenario".to_string(),
  });
  let body = rpc(stream, msg).await;
  if let ResponseMsg::JoinedScenario(_) = body {
    drain_post_scenario_messages(stream).await;
    Ok(())
  } else {
    Err(format!("Expected simple message.  Got {body:?}"))
  }
}

/**
 * Test for `get_designs` in server.
 */
#[test_log::test(tokio::test)]
async fn integration_get_designs() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();

  let _ = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  let body = rpc(&mut stream, RequestMsg::DesignTemplateRequest).await;

  assert!(
    matches!(body, ResponseMsg::DesignTemplateResponse(_)),
    "Improper response to design request received."
  );

  if let ResponseMsg::DesignTemplateResponse(designs) = body {
    assert!(!designs.is_empty(), "Received empty design list.");
    assert!(designs.contains_key("Buccaneer"), "Buccaneer not found in designs.");
    assert!(
      designs.get("Buccaneer").unwrap().name == "Buccaneer",
      "Buccaneer body malformed in design file."
    );
  }
  send_quit(&mut stream).await;
}

#[test_log::test(tokio::test)]
async fn integration_live_reload_pushes_scenarios_and_designs() {
  let port = get_next_port();
  let (_root, scenario_dir, design_dir, added_scenario) = setup_reloadable_test_files(port);
  let mut _server = spawn_server(port, true, Some(scenario_dir.clone()), Some(design_dir.clone()), true)
    .await
    .unwrap();

  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();

  let new_design_name = "Live Reload Test Design";
  append_test_design(&design_dir, new_design_name);
  add_test_scenario(&scenario_dir, &added_scenario);

  let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
  let mut saw_design_refresh = false;
  let mut saw_scenario_refresh = false;
  // A scenario reload also re-sends this player's scenario-failure list, even
  // when it is empty. That empty list is what clears a stale "scenario file(s)
  // failed to load" banner on a client that is already connected, so assert we
  // actually receive it.
  let mut saw_failure_refresh = false;

  while tokio::time::Instant::now() < deadline && (!saw_design_refresh || !saw_scenario_refresh || !saw_failure_refresh)
  {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    match next_response_with_timeout(&mut stream, remaining.min(Duration::from_secs(8))).await {
      ResponseMsg::DesignTemplateResponse(designs) => {
        if designs.contains_key(new_design_name) {
          saw_design_refresh = true;
        }
      }
      ResponseMsg::Scenarios(scenarios) => {
        if scenarios.templates.iter().any(|(name, _)| name == &added_scenario) {
          saw_scenario_refresh = true;
        }
      }
      ResponseMsg::ScenarioLoadErrors(errors) => {
        assert!(
          errors.is_empty(),
          "Live reload reported scenario load failures for a healthy fixture: {errors:?}"
        );
        saw_failure_refresh = true;
      }
      other => panic!("Unexpected live reload response: {other:?}"),
    }
  }

  assert!(
    saw_design_refresh,
    "Did not receive live design refresh containing {new_design_name}."
  );
  assert!(
    saw_scenario_refresh,
    "Did not receive live scenario refresh containing {added_scenario}."
  );
  assert!(
    saw_failure_refresh,
    "Did not receive the scenario-failure refresh that clears a stale load-error banner."
  );

  send_quit(&mut stream).await;
}

/// Saving a scenario from the builder keeps its round limit: the save dialog
/// does not edit it, and it used to be dropped on every save.
#[test_log::test(tokio::test)]
async fn integration_builder_save_keeps_round_limit() {
  // The replies carry ships, which the test reads with the designs.
  callisto::ship::config_test_ship_templates().await;
  let port = get_next_port();
  let (_root, scenario_dir, design_dir, _added) = setup_reloadable_test_files(port);
  // A scenario with a round limit to open in the builder, under a name only
  // this test's scenario directory has. The port is checked free and then
  // bound by the server, and in between another test's server can take it;
  // this test would then be talking to that server, whose scenarios are the
  // real `scenarios/`, and its save would land there. Under a name nobody
  // else has, opening the scenario fails first and nothing is saved.
  let source = format!("round-limit-{port}.json");
  fs::copy("tests/scenarios/round-limit.json", PathBuf::from(&scenario_dir).join(&source)).unwrap();
  let mut _server = spawn_server(port, true, Some(scenario_dir.clone()), Some(design_dir), true)
    .await
    .unwrap();
  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();

  let body = rpc(
    &mut stream,
    RequestMsg::CreateScenario(CreateScenarioMsg {
      name: "SCENARIO-amber-river-lamp".to_string(),
      scenario: source,
      ai_ships: None,
    }),
  )
  .await;
  assert!(
    matches!(body, ResponseMsg::JoinedScenario(_)),
    "Expected to join (if not, this may be another test's server), got {body:?}"
  );
  let _ = stream.next().await.unwrap();
  drain_post_scenario_messages(&mut stream).await;

  let body = rpc(
    &mut stream,
    RequestMsg::SaveScenario(SaveScenarioMsg {
      name: "kept-limit".to_string(),
      display_name: "Kept limit".to_string(),
      description: "Still has its rounds.".to_string(),
      force_overwrite: false,
    }),
  )
  .await;
  assert!(matches!(body, ResponseMsg::ScenarioSaved(_)), "Expected a save, got {body:?}");

  let saved: serde_json::Value =
    serde_json::from_slice(&fs::read(PathBuf::from(&scenario_dir).join("kept-limit.json")).unwrap()).unwrap();
  assert_eq!(
    saved["metadata"]["rounds"],
    json!(8),
    "the round limit was dropped: {}",
    saved["metadata"]
  );
  assert_eq!(saved["metadata"]["name"], json!("Kept limit"));

  send_quit(&mut stream).await;
}

/// The tutorial's builder lesson ends with a save, and the player types the
/// name: whatever they type, a save from a tutorial builder session must
/// answer as a save does and write nothing.
#[test_log::test(tokio::test)]
async fn integration_tutorial_builder_save_writes_nothing() {
  let port = get_next_port();
  let (_root, scenario_dir, design_dir, _added) = setup_reloadable_test_files(port);
  let mut _server = spawn_server(port, true, Some(scenario_dir.clone()), Some(design_dir), true)
    .await
    .unwrap();
  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();

  let body = rpc(
    &mut stream,
    RequestMsg::CreateScenario(CreateScenarioMsg {
      name: "SCENARIO-$TUTORIAL-amber-river-lamp".to_string(),
      scenario: String::new(),
      ai_ships: None,
    }),
  )
  .await;
  assert!(matches!(body, ResponseMsg::JoinedScenario(_)), "Expected to join, got {body:?}");
  // Creating a scenario also sends the scenario list, then the usual state.
  let _ = stream.next().await.unwrap();
  drain_post_scenario_messages(&mut stream).await;

  let body = rpc(
    &mut stream,
    RequestMsg::SaveScenario(SaveScenarioMsg {
      name: "my-first-scenaro".to_string(),
      display_name: "My first scenario".to_string(),
      description: "Practice.".to_string(),
      force_overwrite: false,
    }),
  )
  .await;
  assert!(
    matches!(&body, ResponseMsg::ScenarioSaved(file) if file == "my-first-scenaro.json"),
    "Expected the save to answer as saved, got {body:?}"
  );
  assert!(
    !PathBuf::from(&scenario_dir).join("my-first-scenaro.json").exists(),
    "A tutorial save wrote a scenario file."
  );

  send_quit(&mut stream).await;
}

/**
 * Test that we can get a response to a get request when the entities state is empty (so the response is very simple)
 */
#[tokio::test]
async fn integration_simple_get() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();

  let _ = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  let body = rpc(&mut stream, RequestMsg::EntitiesRequest).await;
  assert!(
    matches!(body, ResponseMsg::EntityResponse(_)),
    "Improper response to get request received."
  );

  if let ResponseMsg::EntityResponse(entities) = body {
    assert!(entities.is_empty(), "Expected empty entities list.");
  }
  send_quit(&mut stream).await;
}

#[tokio::test]
async fn integration_action_without_login() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();

  // Intentionally skip test authenticate here.
  let body = rpc(&mut stream, RequestMsg::EntitiesRequest).await;
  assert!(
    matches!(body, ResponseMsg::PleaseLogin),
    "Expected request to log in, but instead got {body:?}"
  );

  send_quit(&mut stream).await;
}

/**
 * Test that we can add a ship to the server and get it back.
 */
#[test_log::test(tokio::test)]
async fn integration_add_ship() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  // Need this only because we are going to deserialize ships.
  callisto::ship::config_test_ship_templates().await;

  let ship = AddShipMsg {
    name: "ship1".to_string(),
    position: [0.0, 0.0, 0.0].into(),
    velocity: [0.0, 0.0, 0.0].into(),
    design: "Buccaneer".to_string(),
    crew: None,
    weapons: None,
    magazine: None,
    active_sensors: None,
    transmitting: None,
    team: None,
    contacts: None,
    features_on: None,
    controller: None,
    orders: None,
    software: None,
    aboard: None,
    reserve: None,
  };

  let body = rpc(&mut stream, RequestMsg::AddShip(ship)).await;

  assert!(
    matches!(body, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"),
    "Improper response to add ship request received."
  );

  let entities = rpc(&mut stream, RequestMsg::EntitiesRequest).await;

  assert!(
    matches!(entities, ResponseMsg::EntityResponse(_)),
    "Improper response to entities request received."
  );

  if let ResponseMsg::EntityResponse(entities) = entities {
    let compare = json!({"metadata":{"name":"","description":"","owner":""},"filename":"","round":1,"ships":[
        {"name":"ship1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],
         "plan":[[[0.0,0.0,0.0],50000]],
         "design":"Buccaneer",
         "current_hull":160,
         "current_armor":5,
         "current_power":300,
         "current_maneuver":3,
         "current_jump":2,
         "current_fuel":81,
         "current_crew":11,
         "current_computer": 5,
         "current_sensors": "Improved",
         "active_weapons": [true, true, true, true],
         "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
         "dodge_thrust":0,
         "assist_gunners":false,
         "can_jump":false,
         "sensor_locks": [],
         "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
         "magazine": magazine_of("Buccaneer"),
         "loaded": loaded_of("Buccaneer"),
         "software": software_of("Buccaneer"),
         "software_running": software_running_of("Buccaneer")
        }],
        "missiles":[],
        "planets":[],
        "actions":[]});

    assert_json_eq!(sent_state(&entities), compare);
  }
  send_quit(&mut stream).await;
}

/*
 * Test that we can add a ship, a planet, and a missile to the server and get them back.
 */
#[test_log::test(tokio::test)]
async fn integration_add_planet_ship() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  // Need this only because we are going to deserialize ships.
  callisto::ship::config_test_ship_templates().await;

  let mut stream = open_socket(port).await.unwrap();
  let _cookie = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship1".to_string(),
      position: [0.0, 2000.0, 0.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "Buccaneer".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;

  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"));
  drain_entity_response(&mut stream).await;

  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship2".to_string(),
      position: [10000.0, 10000.0, 10000.0].into(),
      velocity: [10000.0, 0.0, 0.0].into(),
      design: "Buccaneer".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"));
  drain_entity_response(&mut stream).await;

  let response = rpc(&mut stream, RequestMsg::EntitiesRequest).await;
  if let ResponseMsg::EntityResponse(entities) = response {
    let compare = json!({"metadata":{"name":"","description":"","owner":""},"filename":"","round":1,"ships":[
        {"name":"ship1","position":[0.0,2000.0,0.0],"velocity":[0.0,0.0,0.0],
         "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
         "current_hull":160,
         "current_armor":5,
         "current_power":300,
         "current_maneuver":3,
         "current_jump":2,
         "current_fuel":81,
         "current_crew":11,
         "current_computer": 5,
         "current_sensors": "Improved",
         "active_weapons": [true, true, true, true],
         "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
         "dodge_thrust":0,
         "assist_gunners":false,
         "can_jump":false,
         "sensor_locks": [],
         "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
         "magazine": magazine_of("Buccaneer"),
         "loaded": loaded_of("Buccaneer"),
         "software": software_of("Buccaneer"),
         "software_running": software_running_of("Buccaneer")
        },
        {"name":"ship2","position":[10000.0,10000.0,10000.0],"velocity":[10000.0,0.0,0.0],
         "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
          "current_hull":160,
         "current_armor":5,
         "current_power":300,
         "current_maneuver":3,
         "current_jump":2,
         "current_fuel":81,
         "current_crew":11,
         "current_computer": 5,
         "current_sensors": "Improved",
         "active_weapons": [true, true, true, true],
         "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
         "dodge_thrust":0,
         "assist_gunners":false,
         "can_jump":false,
         "sensor_locks": [],
         "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
         "magazine": magazine_of("Buccaneer"),
         "loaded": loaded_of("Buccaneer"),
         "software": software_of("Buccaneer"),
         "software_running": software_running_of("Buccaneer")
        }],
          "missiles":[],
          "planets":[],
          "actions":[]});

    assert_json_eq!(sent_state(&entities), compare);
  } else {
    panic!("Improper response to entities request received.");
  }

  let message = rpc(
    &mut stream,
    RequestMsg::AddPlanet(AddPlanetMsg {
      name: "planet1".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      color: "red".to_string(),
      radius: 1.5e6,
      mass: 3e24,
      primary: None,
      visual_effects: vec![],
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add planet action executed"));

  // This time lets just grab the entities that follows each such change (vs requesting one)
  let entities = drain_entity_response(&mut stream).await;

  if let ResponseMsg::EntityResponse(entities) = entities {
    let compare = json!({"metadata":{"name":"","description":"","owner":""},"filename":"","round":1,"planets":[
    {"name":"planet1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],
      "color":"red","radius":1.5e6,"mass":3e24,"visual_effects":[],
      "gravity_radius_1":4_518_071.527_468_022,
      "gravity_radius_05":6_389_518.029_917_002,
      "gravity_radius_025": 9_036_143.054_936_044,
      "gravity_radius_2": 3_194_759.014_958_501}],
    "missiles":[],
    "actions":[],
    "ships":[
        {"name":"ship1","position":[0.0,2000.0,0.0],"velocity":[0.0,0.0,0.0],
         "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
         "current_hull":160,
         "current_armor":5,
         "current_power":300,
         "current_maneuver":3,
         "current_jump":2,
         "current_fuel":81,
         "current_crew":11,
         "current_computer": 5,
         "current_sensors": "Improved",
         "active_weapons": [true, true, true, true],
         "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
         "dodge_thrust":0,
         "assist_gunners":false,
         "can_jump":false,
         "sensor_locks": [],
         "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
         "magazine": magazine_of("Buccaneer"),
         "loaded": loaded_of("Buccaneer"),
         "software": software_of("Buccaneer"),
         "software_running": software_running_of("Buccaneer")
        },
        {"name":"ship2","position":[10000.0,10000.0,10000.0],"velocity":[10000.0,0.0,0.0],
         "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
         "current_hull":160,
         "current_armor":5,
         "current_power":300,
         "current_maneuver":3,
         "current_jump":2,
         "current_fuel":81,
         "current_crew":11,
         "current_computer": 5,
         "current_sensors": "Improved",
         "active_weapons": [true, true, true, true],
         "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
         "dodge_thrust":0,
         "assist_gunners":false,
         "can_jump":false,
         "sensor_locks": [],
         "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
         "magazine": magazine_of("Buccaneer"),
         "loaded": loaded_of("Buccaneer"),
         "software": software_of("Buccaneer"),
         "software_running": software_running_of("Buccaneer")
        }]});

    assert_json_eq!(sent_state(&entities), compare);
  } else {
    panic!("Improper response to entities request received.");
  }

  let message = rpc(
    &mut stream,
    RequestMsg::AddPlanet(AddPlanetMsg {
      name: "planet2".to_string(),
      position: [1_000_000.0, 0.0, 0.0].into(),
      color: "red".to_string(),
      radius: 1.5e6,
      mass: 1e23,
      primary: Some("planet1".to_string()),
      visual_effects: vec![],
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add planet action executed"));

  let entities = drain_entity_response(&mut stream).await;

  if let ResponseMsg::EntityResponse(entities) = entities {
    let compare = json!({"metadata":{"name":"","description":"","owner":""},"filename":"","round":1,"missiles":[],
    "actions":[],
    "planets":[
    {"name":"planet1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],
        "color":"red","radius":1.5e6,"mass":3e24,"visual_effects":[],
        "gravity_radius_1":4_518_071.527_468_022,
        "gravity_radius_05":6_389_518.029_917_002,
        "gravity_radius_025": 9_036_143.054_936_044,
        "gravity_radius_2": 3_194_759.014_958_501},
    {"name":"planet2","position":[1_000_000.0,0.0,0.0],"velocity":[0.0,0.0,14_148.851_543_499_915],
        "color":"red","radius":1.5e6,"mass":1e23,"primary":"planet1","visual_effects":[],
        "gravity_radius_025":1_649_766.461_344_038}],
    "ships":[
    {"name":"ship1","position":[0.0,2000.0,0.0],"velocity":[0.0,0.0,0.0],
     "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
     "current_hull":160,
     "current_armor":5,
     "current_power":300,
     "current_maneuver":3,
     "current_jump":2,
     "current_fuel":81,
     "current_crew":11,
     "current_computer": 5,
     "current_sensors": "Improved",
     "active_weapons": [true, true, true, true],
     "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
     "dodge_thrust":0,
     "assist_gunners":false,
     "can_jump":false,
     "sensor_locks": [],
     "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
     "magazine": magazine_of("Buccaneer"),
         "loaded": loaded_of("Buccaneer"),
     "software": software_of("Buccaneer"),
     "software_running": software_running_of("Buccaneer")
    },
    {"name":"ship2","position":[10000.0,10000.0,10000.0],"velocity":[10000.0,0.0,0.0],
     "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
     "current_hull":160,
     "current_armor":5,
     "current_power":300,
     "current_maneuver":3,
     "current_jump":2,
     "current_fuel":81,
     "current_crew":11,
     "current_computer": 5,
     "current_sensors": "Improved",
     "active_weapons": [true, true, true, true],
     "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
     "dodge_thrust":0,
     "assist_gunners":false,
     "can_jump":false,
     "sensor_locks": [],
     "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
     "magazine": magazine_of("Buccaneer"),
         "loaded": loaded_of("Buccaneer"),
     "software": software_of("Buccaneer"),
     "software_running": software_running_of("Buccaneer")
    }]});

    assert_json_eq!(sent_state(&entities), &compare);
  } else {
    panic!("Improper response to entities request received.");
  }

  send_quit(&mut stream).await;
}

/*
 * Test that creates a ship and then updates its position.
 */
#[tokio::test]
async fn integration_update_ship() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _cookie = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  callisto::ship::config_test_ship_templates().await;

  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship1".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [1000.0, 0.0, 0.0].into(),
      design: "Buccaneer".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;

  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"));
  drain_entity_response(&mut stream).await;

  let _response = rpc(&mut stream, RequestMsg::ModifyActions(EMPTY_FIRE_ACTIONS_MSG)).await;
  let entity_msg = drain_entity_response(&mut stream).await;
  let ResponseMsg::EntityResponse(entities) = entity_msg else {
    panic!("Expected EntityResponse");
  };
  assert!(entities.actions.is_empty(), "Expected an empty action list");

  let response = rpc(&mut stream, RequestMsg::Update).await;
  assert!(matches!(response, ResponseMsg::Effects(eq) if eq.effects.is_empty()));

  let entities = drain_entity_response(&mut stream).await;
  if let ResponseMsg::EntityResponse(entities) = entities {
    let ship = entities.ships.get("ship1").unwrap();
    assert_eq!(ship.get_position(), Vec3::new(1000.0 * DELTA_TIME_F64, 0.0, 0.0));
    assert_eq!(ship.get_velocity(), Vec3::new(1000.0, 0.0, 0.0));
  } else {
    panic!("Improper response to entities request received.");
  }
  send_quit(&mut stream).await;
}

/*
 * Test to create two ships, launch a missile, and advance the round and see the missile move.
 *
 */
#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn integration_update_missile() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _cookie = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  callisto::ship::config_test_ship_templates().await;

  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship1".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [1000.0, 0.0, 0.0].into(),
      design: "System Defense Boat".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: Some(vec!["ship2".to_string()]),
      features_on: None,
      controller: None,
      orders: None,
      software: Some(vec![]),
      aboard: None,
      reserve: None,
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"));
  drain_entity_response(&mut stream).await;

  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship2".to_string(),
      position: [5000.0, 0.0, 5000.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "System Defense Boat".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: Some(vec![]),
      aboard: None,
      reserve: None,
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"));
  drain_entity_response(&mut stream).await;

  let fire_actions = vec![(
    "ship1".to_string(),
    vec![ShipAction::FireAction {
      weapon_id: 1,
      target: "ship2".to_string(),
      called_shot_system: None,
      firing_kind: None,
      salvo_size: None,
      warhead: None,
      fire_control_dm: 0,
      computer_fired: false,
    }],
  )];

  let _response = rpc(&mut stream, RequestMsg::ModifyActions(fire_actions)).await;
  let entity_msg = drain_entity_response(&mut stream).await;
  if let ResponseMsg::EntityResponse(entities) = entity_msg {
    assert!(
      entities.actions.iter().any(|(name, _)| name == "ship1"),
      "Expected ship1 in actions"
    );
  } else {
    panic!("Expected EntityResponse");
  }

  let effects = rpc(&mut stream, RequestMsg::Update).await;
  if let ResponseMsg::Effects(effects) = effects {
    let filtered_effects: Vec<_> = effects
      .effects
      .iter()
      .filter(|e| !matches!(e, EffectMsg::Message { .. }))
      .collect();

    let compare = vec![EffectMsg::ShipImpact {
      target: "ship2".to_string(),
      position: [5000.0, 0.0, 5000.0].into(),
    }];
    assert_json_eq!(filtered_effects, compare);
  } else {
    panic!("Improper response to update request received.");
  }

  // The rack fired three of what it held.
  let mut fired_three = fresh("System Defense Boat").loaded;
  fired_three[1].missiles -= 3;
  let fired_three = serde_json::to_value(&fired_three).unwrap();
  let entities = drain_entity_response(&mut stream).await;
  if let ResponseMsg::EntityResponse(entities) = entities {
    let compare = json!({"metadata":{"name":"","description":"","owner":""},"filename":"","round":2,"ships":[
            {"name":"ship1","position":[360_000.0,0.0,0.0],"velocity":[1000.0,0.0,0.0],
             "plan":[[[0.0,0.0,0.0],50000]],"design":"System Defense Boat",
             "current_hull":88,
             "current_armor":13,
             "current_power":240,
             "current_maneuver":9,
             "current_jump":0,
             "current_fuel":6,
             "current_crew":13,
             "current_computer": 35,
             "current_sensors": "Improved",
             "active_weapons": [true, true],
             "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("System Defense Boat")},
             "dodge_thrust":0,
             "assist_gunners":false,
             "can_jump":false,
             "held_still":true,
             "sensor_locks": [],
             "contacts": ["ship2"],
             "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
             // Three missiles away this round, and the rack shows it.
             "magazine": magazine_of("System Defense Boat"),
             "loaded": fired_three
            },
            {"name":"ship2","position":[5000.0,0.0,5000.0],"velocity":[0.0,0.0,0.0],
             "plan":[[[0.0,0.0,0.0],50000]],"design":"System Defense Boat",
             "current_hull":83,
             "current_armor":13,
             "current_power":240,
             "current_maneuver":9,
             "current_jump":0,
             "current_fuel":6,
             "current_crew":13,
             "current_computer": 35,
             "current_sensors": "Improved",
             "active_weapons": [true, true],
             "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("System Defense Boat")},
             "dodge_thrust":0,
             "assist_gunners":false,
             "can_jump":false,
             "under_fire":true,
             "held_still":true,
             "sensor_locks": [],
             "contacts": ["ship1"],
             "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
             "magazine": magazine_of("System Defense Boat"),
         "loaded": loaded_of("System Defense Boat")
            }],
            "missiles":[],"planets":[],"actions":[["ship1", [{"FireAction":{"weapon_id":1,"target":"ship2"}}]]]});

    assert_json_eq!(sent_state(&entities), compare);
  } else {
    panic!("Improper response to entities request received.");
  }

  send_quit(&mut stream).await;
}

/*
 * Test that we can add a ship, then remove it, and test that the entities list is empty.
 */
#[tokio::test]
async fn integration_remove_ship() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _cookie = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  callisto::ship::config_test_ship_templates().await;

  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship1".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "Buccaneer".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"));
  drain_entity_response(&mut stream).await;

  let message = rpc(&mut stream, RequestMsg::Remove("ship1".to_string())).await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Remove action executed"));

  let entities = drain_entity_response(&mut stream).await;

  if let ResponseMsg::EntityResponse(entities) = entities {
    assert!(entities.ships.is_empty());
    assert!(entities.missiles.is_empty());
    assert!(entities.planets.is_empty());
  } else {
    panic!("Improper response to entities request received.");
  }

  send_quit(&mut stream).await;
}

/// Removing a planet that another planet orbits used to corrupt entity
/// state so the next deep-clone (`check_references`) would panic and crash
/// the tokio worker. The fix is two-fold:
/// 1. `Entities::remove` refuses to remove a planet with children, returning
///    an actionable error to the client.
/// 2. `Entities::deep_copy` returns a `Result` so that even if a dangling
///    reference slips through, we surface an `Error` response instead of
///    panicking the worker.
/// This test exercises (1): place a star + orbiting planet, attempt to
/// remove the star, expect an error message and both bodies still present.
#[tokio::test]
async fn integration_remove_planet_with_children_rejected() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _cookie = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  // Star
  let message = rpc(
    &mut stream,
    RequestMsg::AddPlanet(AddPlanetMsg {
      name: "Star".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      color: "yellow".to_string(),
      radius: 1.0e9,
      mass: 2.0e30,
      primary: None,
      visual_effects: vec![],
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add planet action executed"));
  drain_entity_response(&mut stream).await;

  // Child planet
  let message = rpc(
    &mut stream,
    RequestMsg::AddPlanet(AddPlanetMsg {
      name: "Earth".to_string(),
      position: [1.5e11, 0.0, 0.0].into(),
      color: "blue".to_string(),
      radius: 6.4e6,
      mass: 6.0e24,
      primary: Some("Star".to_string()),
      visual_effects: vec![],
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add planet action executed"));
  drain_entity_response(&mut stream).await;

  // Attempting to delete the Star should be REJECTED (Earth still orbits it).
  let message = rpc(&mut stream, RequestMsg::Remove("Star".to_string())).await;
  match message {
    ResponseMsg::Error(err) => {
      assert!(
        err.contains("Star") && err.contains("Earth"),
        "Expected error to mention both planet names, got: {err}"
      );
    }
    other => panic!("Expected Error response, got {other:?}"),
  }

  // Verify nothing changed: both planets still present, no entity response leaked.
  let body = rpc(&mut stream, RequestMsg::EntitiesRequest).await;
  match body {
    ResponseMsg::EntityResponse(entities) => {
      assert_eq!(entities.planets.len(), 2, "Both planets should remain");
    }
    other => panic!("Expected EntityResponse, got {other:?}"),
  }

  // Removing the child first should succeed, and only THEN the parent.
  let message = rpc(&mut stream, RequestMsg::Remove("Earth".to_string())).await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Remove action executed"));
  drain_entity_response(&mut stream).await;

  let message = rpc(&mut stream, RequestMsg::Remove("Star".to_string())).await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Remove action executed"));
  drain_entity_response(&mut stream).await;

  send_quit(&mut stream).await;
}

/**
 * Test that creates a ship entity, assigns an acceleration, and then gets all entities to check that the acceleration is properly set.
 */
#[tokio::test]
async fn integration_set_acceleration() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _cookie = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  callisto::ship::config_test_ship_templates().await;

  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship1".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "Buccaneer".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"));

  let entities = drain_entity_response(&mut stream).await;
  if let ResponseMsg::EntityResponse(entities) = entities {
    let ship = entities.ships.get("ship1").unwrap();
    let flight_plan = &ship.plan;
    assert_eq!(flight_plan.first().0, [0.0, 0.0, 0.0].into());
    assert_eq!(flight_plan.first().1, DEFAULT_ACCEL_DURATION);
    assert!(!flight_plan.has_second());
  }

  let message = rpc(
    &mut stream,
    RequestMsg::SetPlan(SetPlanMsg {
      name: "ship1".to_string(),
      plan: vec![([1.0, 2.0, 2.0].into(), 50000)].into(),
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Set acceleration action executed"));

  let entities = drain_entity_response(&mut stream).await;
  if let ResponseMsg::EntityResponse(entities) = entities {
    let ship = entities.ships.get("ship1").unwrap();
    let flight_plan = &ship.plan;
    assert_eq!(flight_plan.first().0, [1.0, 2.0, 2.0].into());
    assert_eq!(flight_plan.first().1, DEFAULT_ACCEL_DURATION);
    assert!(!flight_plan.has_second());
  }

  send_quit(&mut stream).await;
}

/**
 * Test that will compute a simple path and return it, checking if the simple computation is correct.
 */
#[tokio::test]
async fn integration_plot_course_basic() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _cookie = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  callisto::ship::config_test_ship_templates().await;

  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship1".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "Buccaneer".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"));
  drain_entity_response(&mut stream).await;

  let message = rpc(
    &mut stream,
    RequestMsg::PlotCourse(PlotCourseMsg {
      ship: "ship1".to_string(),
      target: Some(CourseTarget::Point([58_842_000.0, 0.0, 0.0].into())),
      grav_comp_off: false,
      order: CourseOrder::Navigate {
        standoff: Some(0.0),
        overrides: TargetOverrides::default(),
      },
    }),
  )
  .await;

  if let ResponseMsg::Course(plan) = message {
    assert_eq!(plan.path.len(), 10);
    assert_eq!(plan.path[0], Vec3::zero());
    // Position tolerance is absolute, and these coordinates are ~1e6-1e7 m, so 1e-5
    // is ~1e-12 relative - tighter than the bang-bang solver's own convergence.
    // 1e-3 (a millimetre over thousands of km) absorbs cross-platform float noise.
    assert_ulps_eq!(
      plan.path[1],
      Vec3 {
        x: 1_906_480.8,
        y: 0.0,
        z: 0.0
      },
      epsilon = 1e-3
    );
    assert_ulps_eq!(
      plan.path[2],
      Vec3 {
        x: 7_625_923.2,
        y: 0.0,
        z: 0.0
      },
      epsilon = 1e-3
    );
    assert_ulps_eq!(plan.end_velocity, Vec3::zero(), epsilon = 1e-5);
    let (a, t) = plan.course.plan.first().into();
    assert_ulps_eq!(a, Vec3 { x: 3.0, y: 0.0, z: 0.0 } * G, epsilon = 1e-5);
    assert_eq!(t, 1414);

    if let Some(accel) = plan.course.plan.second() {
      let (a, _t) = accel.into();
      assert_ulps_eq!(
        a,
        Vec3 {
          x: -3.0,
          y: 0.0,
          z: 0.0
        } * G,
        epsilon = 1e-5
      );
    } else {
      panic!("Expecting second acceleration.");
    }
    assert_eq!(t, 1414);
  } else {
    panic!("Improper response to compute path request received: {message:?}");
  }

  send_quit(&mut stream).await;
}

/**
 * Test that will compute a path with standoff value
 */
#[test_log::test(tokio::test)]
async fn integration_plot_course_with_standoff() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  callisto::ship::config_test_ship_templates().await;

  // Add test ship
  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship1".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "Buccaneer".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"));
  drain_entity_response(&mut stream).await;

  // Compute path with standoff
  let message = rpc(
    &mut stream,
    RequestMsg::PlotCourse(PlotCourseMsg {
      ship: "ship1".to_string(),
      target: Some(CourseTarget::Point([58_842_000.0, 0.0, 0.0].into())),
      grav_comp_off: false,
      order: CourseOrder::Navigate {
        standoff: Some(60000.0),
        overrides: TargetOverrides::default(),
      },
    }),
  )
  .await;

  if let ResponseMsg::Course(plan) = message {
    assert_eq!(plan.path.len(), 10);
    assert_eq!(plan.path[0], Vec3::zero());
    // Position tolerance is absolute, and these coordinates are ~1e6-1e7 m, so 1e-5
    // is ~1e-12 relative - tighter than the bang-bang solver's own convergence.
    // 1e-3 (a millimetre over thousands of km) absorbs cross-platform float noise.
    assert_ulps_eq!(
      plan.path[1],
      Vec3 {
        x: 1_906_480.8,
        y: 0.0,
        z: 0.0
      },
      epsilon = 1e-3
    );
    assert_ulps_eq!(
      plan.path[2],
      Vec3 {
        x: 7_625_923.2,
        y: 0.0,
        z: 0.0
      },
      epsilon = 1e-3
    );
    assert_ulps_eq!(plan.end_velocity, Vec3::zero(), epsilon = 1e-7);

    let (a, t) = plan.course.plan.first().into();
    assert_ulps_eq!(a, Vec3 { x: 3.0, y: 0.0, z: 0.0 } * G, epsilon = 1e-5);
    assert_eq!(t, 1413);

    if let Some(accel) = plan.course.plan.second() {
      let (a, _t) = accel.into();
      assert_ulps_eq!(
        a,
        Vec3 {
          x: -3.0,
          y: 0.0,
          z: 0.0
        } * G,
        epsilon = 1e-5
      );
    } else {
      panic!("Expecting second acceleration.");
    }
    assert_eq!(t, 1413);
  } else {
    panic!("Expected FlightPath response");
  }

  send_quit(&mut stream).await;
}

/**
 * Test various malformed requests to ensure proper error handling
 */
#[test_log::test(tokio::test)]
async fn integration_malformed_requests() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  // Test invalid ship design
  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "bad_ship".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "NonexistentDesign".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::Error(_)));

  // Test invalid planet primary
  let message = rpc(
    &mut stream,
    RequestMsg::AddPlanet(AddPlanetMsg {
      name: "planet1".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      color: "red".to_string(),
      primary: Some("InvalidPrimary".to_string()),
      radius: 1.5e6,
      mass: 3e24,
      visual_effects: vec![],
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::Error(_)));

  // Test invalid compute path request
  let message = rpc(
    &mut stream,
    RequestMsg::PlotCourse(PlotCourseMsg {
      ship: "nonexistent_ship".to_string(),
      target: Some(CourseTarget::Point([0.0, 0.0, 0.0].into())),
      grav_comp_off: false,
      order: CourseOrder::Navigate {
        standoff: Some(0.0),
        overrides: TargetOverrides::default(),
      },
    }),
  )
  .await;
  assert!(
    matches!(message, ResponseMsg::Error(_)),
    "Expected error for invalid compute path request, got {message:?}"
  );

  // This isn't an error but want to print this warning at the same log level as errors.
  error!(
    "(integration_malformed_requests) Expect an error to occur after this from server (Failed to parse, expected f64)"
  );
  // Test invalid flight plan
  let message = rpc(
    &mut stream,
    RequestMsg::SetPlan(SetPlanMsg {
      name: "nonexistent_ship".to_string(),
      plan: vec![([f64::NAN, 0.0, 0.0].into(), 1000)].into(),
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::Error(_)));
  // Test fire action with invalid parameters
  let _response = rpc(
    &mut stream,
    RequestMsg::ModifyActions(vec![(
      "nonexistent_ship".to_string(),
      vec![ShipAction::FireAction {
        weapon_id: 0,
        target: "nonexistent_target".to_string(),
        called_shot_system: None,
        firing_kind: None,
        salvo_size: None,
        warhead: None,
        fire_control_dm: 0,
        computer_fired: false,
      }],
    )]),
  )
  .await;
  drain_entity_response(&mut stream).await;
  let message = rpc(&mut stream, RequestMsg::Update).await;
  assert!(
    matches!(&message, ResponseMsg::Effects(x) if x.effects.is_empty()),
    "Expected empty effects for invalid fire action, got {message:?}"
  );

  send_quit(&mut stream).await;
}

#[test_log::test(tokio::test)]
async fn integration_bad_requests() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  // Test setting crew actions for non-existent ship
  let msg = RequestMsg::SetPilotActions(SetPilotActions {
    ship_name: "ship1".to_string(),
    dodge_thrust: Some(3),
    assist_gunners: Some(true),
    safeties_off: None,
  });
  let response = rpc(&mut stream, msg).await;
  assert!(matches!(response, ResponseMsg::Error(_)));

  // Test adding planet with invalid primary
  let msg = RequestMsg::AddPlanet(AddPlanetMsg {
    name: "planet1".to_string(),
    position: [0.0, 0.0, 0.0].into(),
    color: "red".to_string(),
    primary: Some("InvalidPlanet".to_string()),
    radius: 1.5e6,
    mass: 3e24,
    visual_effects: vec![],
  });
  let response = rpc(&mut stream, msg).await;
  assert!(matches!(response, ResponseMsg::Error(_)));

  // Test removing non-existent ship
  let msg = RequestMsg::Remove("ship1".to_string());
  let response = rpc(&mut stream, msg).await;
  assert!(matches!(response, ResponseMsg::Error(_)));

  // Test setting flight plan for non-existent ship
  let msg = RequestMsg::SetPlan(SetPlanMsg {
    name: "ship1".to_string(),
    plan: vec![([1.0, 2.0, 2.0].into(), 50000)].into(),
  });
  let response = rpc(&mut stream, msg).await;
  assert!(matches!(response, ResponseMsg::Error(_)));

  // Test fire action with invalid weapon_id
  let msg = RequestMsg::ModifyActions(vec![(
    "ship1".to_string(),
    vec![ShipAction::FireAction {
      weapon_id: usize::MAX,
      target: "ship2".to_string(),
      called_shot_system: None,
      firing_kind: None,
      salvo_size: None,
      warhead: None,
      fire_control_dm: 0,
      computer_fired: false,
    }],
  )]);
  let _response = rpc(&mut stream, msg).await;
  drain_entity_response(&mut stream).await;

  let response = rpc(&mut stream, RequestMsg::Update).await;

  assert!(
    matches!(&response, ResponseMsg::Effects(x) if x.effects.is_empty()),
    "Expected empty effects for invalid weapon_id. Instead got {response:?}"
  );

  send_quit(&mut stream).await;
}

#[tokio::test]
async fn integration_fail_login() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  // Test unauthenticated connection. This goes through `open_socket` rather
  // than calling `connect_async` directly so that it waits for the server to
  // come up like every other test, instead of racing its startup.
  #[cfg(feature = "no_tls_upgrade")]
  {
    assert!(
      open_socket(port).await.is_ok(),
      "Expected connection to succeed without TLS upgrade"
    );
  }
  #[cfg(not(feature = "no_tls_upgrade"))]
  {
    let socket_url = format!("ws://127.0.0.1:{port}/ws");
    assert!(
      connect_async(socket_url).await.is_err(),
      "Expected connection to fail without authentication"
    );
  }

  // Test invalid authentication
  let mut stream = open_socket(port).await.unwrap();
  let message = rpc(
    &mut stream,
    RequestMsg::Login(LoginMsg {
      code: "invalid_code".to_string(),
    }),
  )
  .await;
  assert!(
    matches!(message, ResponseMsg::Error(_)),
    "Expected error for invalid authentication. Got: {message:?}"
  );

  send_quit(&mut stream).await;
}

/**
 * Test setting crew actions through WebSocket
 */
#[test_log::test(tokio::test)]
async fn integration_set_crew_actions() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  callisto::ship::config_test_ship_templates().await;

  // First add a ship to test with
  let mut crew = Crew::default();
  crew.set_skill(Skills::Pilot, 2);
  crew.set_skill(Skills::EngineeringJump, 1);
  crew.set_skill(Skills::EngineeringPower, 3);
  crew.set_skill(Skills::EngineeringManeuver, 2);
  crew.set_skill(Skills::Sensors, 1);
  crew.add_gunnery(0);
  crew.add_gunnery(1);
  crew.add_gunnery(2);

  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "test_ship".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "Buccaneer".to_string(),
      crew: Some(crew),
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;

  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"));

  // Verify the crew skills were set by checking entities
  let response = drain_entity_response(&mut stream).await;

  if let ResponseMsg::EntityResponse(entities) = response {
    let ship = entities.ships.get("test_ship").unwrap();
    let crew = ship.get_crew();
    debug!("(integration_set_crew_actions) Crew: ({:?})", crew);
    assert_eq!(crew.get_pilot(), 2);
    assert_eq!(crew.get_engineering_jump(), 1);
    assert_eq!(crew.get_engineering_power(), 3);
    assert_eq!(crew.get_engineering_maneuver(), 2);
    assert_eq!(crew.get_gunnery(0), 0);
    assert_eq!(crew.get_gunnery(1), 1);
    assert_eq!(crew.get_gunnery(2), 2);
  } else {
    panic!("Expected EntityResponse");
  }

  // Test successful crew actions set
  let message = rpc(
    &mut stream,
    RequestMsg::SetPilotActions(SetPilotActions {
      ship_name: "test_ship".to_string(),
      dodge_thrust: Some(1),
      assist_gunners: Some(true),
      safeties_off: None,
    }),
  )
  .await;

  assert!(matches!(message, ResponseMsg::SimpleMsg(_)));
  drain_entity_response(&mut stream).await;

  // Test setting crew actions for non-existent ship
  let message = rpc(
    &mut stream,
    RequestMsg::SetPilotActions(SetPilotActions {
      ship_name: "nonexistent_ship".to_string(),
      dodge_thrust: Some(1),
      assist_gunners: Some(true),
      safeties_off: None,
    }),
  )
  .await;

  assert!(matches!(message, ResponseMsg::Error(_)));

  send_quit(&mut stream).await;
}

#[test_log::test(tokio::test)]
async fn integration_multi_client_test() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream1 = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream1).await.unwrap();
  test_create_scenario(&mut stream1).await.unwrap();
  let mut stream2 = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream2).await.unwrap();
  test_join_scenario(&mut stream2).await.unwrap();
  let mut stream3 = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream3).await.unwrap();
  test_join_scenario(&mut stream3).await.unwrap();

  callisto::ship::config_test_ship_templates().await;
  rpc(
    &mut stream1,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship1".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "Buccaneer".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;

  rpc(
    &mut stream2,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship2".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "Buccaneer".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;

  // Each player is sent world updates as ships are added, but one queued
  // behind a newer one is dropped, so how many stream3 sees depends on timing.
  // Read them until one shows all three ships.
  let request = RequestMsg::AddShip(AddShipMsg {
    name: "ship3".to_string(),
    position: [0.0, 0.0, 0.0].into(),
    velocity: [0.0, 0.0, 0.0].into(),
    design: "Buccaneer".to_string(),
    crew: None,
    weapons: None,
    magazine: None,
    active_sensors: None,
    transmitting: None,
    team: None,
    contacts: None,
    features_on: None,
    controller: None,
    orders: None,
    software: None,
    aboard: None,
    reserve: None,
  });
  stream3.send(serde_json::to_string(&request).unwrap().into()).await.unwrap();
  loop {
    let reply = next_response_with_timeout(&mut stream3, Duration::from_secs(10)).await;
    if matches!(reply, ResponseMsg::EntityResponse(ref entities) if entities.ships.len() == 3) {
      break;
    }
  }

  send_quit(&mut stream1).await;
}

#[cfg_attr(feature = "ci", ignore = "Not testable in CI environment.")]
#[tokio::test]
async fn integration_create_regular_server() {
  let port_1 = get_next_port();
  let port_2 = get_next_port();

  // Test regular server
  let mut server1 = spawn_server(port_1, false, None, None, true).await.unwrap();
  assert!(server1.try_wait().unwrap().is_none());

  // Test server with design directory
  let mut server2 = spawn_server(
    port_2,
    false,
    Some("./scenarios".to_string()),
    Some("./ship_templates".to_string()),
    true,
  )
  .await
  .unwrap();
  assert!(server2.try_wait().unwrap().is_none());
}

// ---------- Register / blacklist / kick-on-reload integration tests ----------

/// Build a per-test scratch dir + write a v1 users file holding the supplied
/// active and blacklisted emails. Returns `(scratch_dir, users_file_path)`.
fn seed_users_file(port: u16, active: &[&str], blacklisted: &[&str]) -> (PathBuf, String) {
  let root = std::env::temp_dir().join(format!("callisto_users_{port}_{}", std::process::id()));
  if root.exists() {
    fs::remove_dir_all(&root).unwrap();
  }
  fs::create_dir_all(&root).unwrap();
  let users_file = root.join("authorized_users.json");

  let mut users = Vec::<serde_json::Value>::new();
  for email in active {
    users.push(json!({"email": email.to_lowercase(), "status": "active", "registered_at": 1}));
  }
  for email in blacklisted {
    users.push(json!({
      "email": email.to_lowercase(),
      "status": "blacklisted",
      "registered_at": 1,
      "blacklisted_at": 2,
    }));
  }
  let body = json!({"version": 1, "users": users});
  fs::write(&users_file, serde_json::to_string_pretty(&body).unwrap()).unwrap();
  (root, users_file.to_string_lossy().into_owned())
}

async fn spawn_with_users_file(port: u16, users_file: String) -> Child {
  spawn_server_full(port, true, None, None, Some(users_file), false, None)
    .await
    .unwrap()
}

#[test_log::test(tokio::test)]
async fn integration_register_new_user_success() {
  let port = get_next_port();
  // Seed an empty users file so newuser@example.com is neither active nor
  // blacklisted; Register should add it and return AuthResponse.
  let (_root, users_path) = seed_users_file(port, &[], &[]);
  let _server = spawn_with_users_file(port, users_path).await;

  let mut stream = open_socket(port).await.unwrap();
  let body = rpc(
    &mut stream,
    RequestMsg::Register(LoginMsg {
      code: "test_code_new".to_string(),
    }),
  )
  .await;
  match body {
    ResponseMsg::AuthResponse(resp) => {
      assert_eq!(resp.email, "newuser@example.com");
    }
    other => panic!("Expected AuthResponse on register success, got {other:?}"),
  }
  drain_initialization_messages(&mut stream).await;
  send_quit(&mut stream).await;
}

#[test_log::test(tokio::test)]
async fn integration_register_already_registered() {
  let port = get_next_port();
  // alice is already active; registering again should yield ALREADY_REGISTERED.
  let (_root, users_path) = seed_users_file(port, &["alice@example.com"], &[]);
  let _server = spawn_with_users_file(port, users_path).await;

  let mut stream = open_socket(port).await.unwrap();
  let body = rpc(
    &mut stream,
    RequestMsg::Register(LoginMsg {
      code: "test_code_alice".to_string(),
    }),
  )
  .await;
  match body {
    ResponseMsg::Error(msg) => assert_eq!(msg, "ALREADY_REGISTERED"),
    other => panic!("Expected Error(ALREADY_REGISTERED), got {other:?}"),
  }
  send_quit(&mut stream).await;
}

#[test_log::test(tokio::test)]
async fn integration_register_blacklisted_email() {
  let port = get_next_port();
  let (_root, users_path) = seed_users_file(port, &[], &["eve@example.com"]);
  let _server = spawn_with_users_file(port, users_path).await;

  let mut stream = open_socket(port).await.unwrap();
  let body = rpc(
    &mut stream,
    RequestMsg::Register(LoginMsg {
      code: "test_code_eve".to_string(),
    }),
  )
  .await;
  match body {
    ResponseMsg::Error(msg) => assert_eq!(msg, "NOT_AUTHORIZED"),
    other => panic!("Expected Error(NOT_AUTHORIZED), got {other:?}"),
  }
  send_quit(&mut stream).await;
}

#[test_log::test(tokio::test)]
async fn integration_login_blacklisted_email() {
  let port = get_next_port();
  // eve was previously a registered user but is now blacklisted: login must
  // be rejected with the wire-pinned NOT_AUTHORIZED tag.
  let (_root, users_path) = seed_users_file(port, &[], &["eve@example.com"]);
  let _server = spawn_with_users_file(port, users_path).await;

  let mut stream = open_socket(port).await.unwrap();
  let body = rpc(
    &mut stream,
    RequestMsg::Login(LoginMsg {
      code: "test_code_eve".to_string(),
    }),
  )
  .await;
  match body {
    ResponseMsg::Error(msg) => assert_eq!(msg, "NOT_AUTHORIZED"),
    other => panic!("Expected Error(NOT_AUTHORIZED) on blacklisted login, got {other:?}"),
  }
  send_quit(&mut stream).await;
}

#[test_log::test(tokio::test)]
async fn integration_users_message_uses_display_name() {
  let port = get_next_port();
  // Use the default test_code (test@example.com) so we hit the well-known
  // test user; that mock-code path skips the directory check.
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  // Grab the users response from the create-scenario flow. We re-issue an
  // EntitiesRequest to settle the queue, then ask for users via SetRole
  // (which echoes a Users message). Easier: just take the existing one off
  // the wire from create_scenario.
  // The drain_post_scenario_messages already consumed it. Trigger a new
  // Users response by issuing SetRole.
  let _ = rpc(
    &mut stream,
    RequestMsg::SetRole(callisto::payloads::ChangeRole {
      roles: vec![callisto::payloads::Role::General],
      ship: None,
      ships: vec![],
    }),
  )
  .await;
  let users_msg = next_response_with_timeout(&mut stream, Duration::from_secs(2)).await;
  match users_msg {
    ResponseMsg::Users(users) => {
      assert!(!users.is_empty(), "Users response should not be empty");
      // Display name = local part. test@example.com → "test".
      assert!(
        users.iter().any(|u| u.display_name == "test"),
        "Expected a user with display_name 'test', got {users:?}"
      );
      // Wire shape MUST NOT carry the email field (renamed to display_name).
      let serialized = serde_json::to_value(&users).unwrap();
      let users_arr = serialized.as_array().unwrap();
      assert!(
        users_arr.iter().all(|u| !u.as_object().unwrap().contains_key("email")),
        "UserData on the wire must not contain an `email` field"
      );
      assert!(
        users_arr.iter().all(|u| u.as_object().unwrap().contains_key("display_name")),
        "UserData on the wire must contain a `display_name` field"
      );
    }
    other => panic!("Expected Users response, got {other:?}"),
  }
  send_quit(&mut stream).await;
}

#[test_log::test(tokio::test)]
async fn integration_blacklist_kick_on_reload() {
  let port = get_next_port();
  // alice is initially active; she logs in successfully. Then we rewrite the
  // users file to blacklist her; the watcher (polling every 200ms in test mode) should pick it up,
  // emit ReloadNotification::AuthorizedUsers, and the processor should
  // force-disconnect her socket.
  let (_root, users_path) = seed_users_file(port, &["alice@example.com"], &[]);
  let _server = spawn_with_users_file(port, users_path.clone()).await;

  let mut stream = open_socket(port).await.unwrap();
  let body = rpc(
    &mut stream,
    RequestMsg::Login(LoginMsg {
      code: "test_code_alice".to_string(),
    }),
  )
  .await;
  assert!(matches!(body, ResponseMsg::AuthResponse(_)), "Login should succeed: {body:?}");
  drain_initialization_messages(&mut stream).await;

  // Rewrite the users file to blacklist alice.
  let body = json!({
    "version": 1,
    "users": [
      {"email":"alice@example.com","status":"blacklisted","registered_at":1,"blacklisted_at":2}
    ]
  });
  fs::write(&users_path, serde_json::to_string_pretty(&body).unwrap()).unwrap();
  // The watcher compares modification times in whole seconds, so a rewrite
  // in the same second the server read the file would go unseen. Stamp it
  // clearly later.
  fs::File::options()
    .write(true)
    .open(&users_path)
    .unwrap()
    .set_modified(std::time::SystemTime::now() + Duration::from_secs(2))
    .unwrap();

  // Wait up to ~12s for the watcher poll to fire and the kick to land. The
  // socket should close (Close frame or stream end).
  let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
  let mut closed = false;
  while tokio::time::Instant::now() < deadline {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    match timeout(remaining.min(Duration::from_secs(8)), stream.next()).await {
      Ok(Some(Err(_))) => {
        closed = true;
        break;
      }
      Ok(Some(Ok(msg))) if msg.is_close() => {
        closed = true;
        break;
      }
      // Anything else (broadcast, timeout, None): keep polling.
      _ => {}
    }
  }
  assert!(closed, "Expected the blacklisted user's socket to be closed within ~12s");

  // Original socket was closed by the kick. Open a fresh one and send Quit
  // to invoke the test-mode shutdown hook so the server task terminates and
  // the test doesn't leak resources.
  let mut shutdown_stream = open_socket(port).await.unwrap();
  send_quit(&mut shutdown_stream).await;
}

/// With nobody refereeing, the last crew to say Ready ends the round for the
/// table: the results come back stamped with the round they resolved, and the
/// world comes back one round on.
#[test_log::test(tokio::test)]
async fn integration_last_ready_advances_the_round() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();

  // Take a ship: a player with one is crew, not referee.
  let _ = rpc(
    &mut stream,
    RequestMsg::SetRole(callisto::payloads::ChangeRole {
      roles: vec![callisto::payloads::Role::General],
      ship: Some("Lone".to_string()),
      ships: vec![],
    }),
  )
  .await;
  let _ = next_response_with_timeout(&mut stream, Duration::from_secs(2)).await;

  match rpc(&mut stream, RequestMsg::SetReady(true)).await {
    ResponseMsg::Effects(results) => assert_eq!(results.round, 1, "the results are round 1's"),
    other => panic!("Expected the round to advance, got {other:?}"),
  }
  match next_response_with_timeout(&mut stream, Duration::from_secs(2)).await {
    ResponseMsg::EntityResponse(entities) => assert_eq!(entities.round, 2),
    other => panic!("Expected the world one round on, got {other:?}"),
  }
  match next_response_with_timeout(&mut stream, Duration::from_secs(2)).await {
    ResponseMsg::Users(users) => assert!(users.iter().all(|user| !user.ready), "ready is cleared for the new round"),
    other => panic!("Expected the cleared ready list, got {other:?}"),
  }
  send_quit(&mut stream).await;
}

/// A service logs in with a token rather than a Google code. A wrong token is
/// refused with the one pinned tag; the right one logs in, and the connection
/// can then do what any player can.
#[test_log::test(tokio::test)]
async fn integration_service_login() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;
  let mut stream = open_socket(port).await.unwrap();

  let refused = rpc(
    &mut stream,
    RequestMsg::ServiceLogin(callisto::payloads::ServiceLoginMsg {
      token: "not-the-token".to_string(),
    }),
  )
  .await;
  assert!(
    matches!(&refused, ResponseMsg::Error(tag) if tag == "SERVICE_AUTH_FAILED"),
    "got {refused:?}"
  );

  let accepted = rpc(
    &mut stream,
    RequestMsg::ServiceLogin(callisto::payloads::ServiceLoginMsg {
      token: TEST_SERVICE_TOKEN.to_string(),
    }),
  )
  .await;
  match accepted {
    ResponseMsg::AuthResponse(auth) => assert_eq!(auth.email, callisto::service_auth::SHARED_SECRET_IDENTITY),
    other => panic!("Expected the service to be logged in, got {other:?}"),
  }
  drain_initialization_messages(&mut stream).await;
  test_create_scenario(&mut stream).await.unwrap();
  send_quit(&mut stream).await;
}

/// An AI crew that is released drops its connection, and leaves the game:
/// the people still in it are sent a Users list without it. A person whose
/// connection drops keeps their seat, to come back to.
#[test_log::test(tokio::test)]
async fn integration_a_dropped_service_leaves_the_game() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;
  let service_name = callisto::service_auth::SHARED_SECRET_IDENTITY
    .split('@')
    .next()
    .unwrap()
    .to_string();
  let has_service = |users: &[callisto::payloads::UserData]| users.iter().any(|u| u.display_name == service_name);

  let mut gm = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut gm).await.unwrap();
  test_create_scenario(&mut gm).await.unwrap();

  let mut service = open_socket(port).await.unwrap();
  let accepted = rpc(
    &mut service,
    RequestMsg::ServiceLogin(callisto::payloads::ServiceLoginMsg {
      token: TEST_SERVICE_TOKEN.to_string(),
    }),
  )
  .await;
  assert!(matches!(accepted, ResponseMsg::AuthResponse(_)), "got {accepted:?}");
  drain_initialization_messages(&mut service).await;
  test_join_scenario(&mut service).await.unwrap();

  // The GM sees the service join...
  let mut seen = false;
  while !seen {
    if let ResponseMsg::Users(users) = next_response_with_timeout(&mut gm, Duration::from_secs(5)).await {
      seen = has_service(&users);
    }
  }
  // ...and, once its connection drops, leave. Within a deadline: other
  // messages keep arriving, so waiting on each one alone would never fail.
  service.close(None).await.unwrap();
  let gone = timeout(Duration::from_secs(10), async {
    loop {
      if let ResponseMsg::Users(users) = next_response_with_timeout(&mut gm, Duration::from_secs(5)).await {
        if !has_service(&users) {
          return;
        }
      }
    }
  })
  .await;
  assert!(gone.is_ok(), "the GM was never sent a Users list without the dropped service");
  send_quit(&mut gm).await;
}

/// A stand-in AI service: its URL, and what it is told as it comes. Each
/// side held open on it is reported as `/crew` and the side, once for every
/// message stating the side, and as `/release` and the side when its
/// connection closes.
// The handshake callback's error type is tungstenite's, not ours.
#[allow(clippy::result_large_err)]
async fn fake_ai_service() -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
  use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let ai_url = format!("http://{}", listener.local_addr().unwrap());
  let (calls_tx, calls_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
  tokio::spawn(async move {
    while let Ok((stream, _)) = listener.accept().await {
      let calls_tx = calls_tx.clone();
      tokio::spawn(async move {
        let mut path = String::new();
        let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(stream, |request: &Request, response: Response| {
          path = request.uri().path().to_string();
          Ok(response)
        })
        .await
        else {
          return;
        };
        let mut side = String::new();
        while let Some(Ok(message)) = socket.next().await {
          match message {
            tokio_tungstenite::tungstenite::Message::Text(text) => {
              side = text.to_string();
              let _ = calls_tx.send(format!("{path} {side}"));
            }
            tokio_tungstenite::tungstenite::Message::Close(_) => break,
            _ => {}
          }
        }
        let _ = calls_tx.send(format!("/release {side}"));
      });
    }
  });
  (ai_url, calls_rx)
}

/// The next call a stand-in AI service received, or `None` after a wait.
async fn next_call(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> Option<String> {
  tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.ok().flatten()
}

/// Whether the AI service is called again soon. For asserting it is not:
/// the calls a game makes come together, so half a second is plenty, where
/// waiting out [`next_call`]'s five seconds made this the suite's slowest test.
async fn another_call_soon(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> Option<String> {
  tokio::time::timeout(Duration::from_millis(500), rx.recv()).await.ok().flatten()
}

/// Switching a ship to AI from a console asks the AI service to crew its
/// side, and switching it back releases the side.
#[test_log::test(tokio::test)]
async fn integration_switching_to_ai_calls_the_ai_service() {
  callisto::ship::config_test_ship_templates().await;

  let (ai_url, mut calls_rx) = fake_ai_service().await;

  // The AI plays with the trained network, so anyone may use it: the test
  // user has no AI permission.
  let port = get_next_port();
  let _server = spawn_server_full(port, true, None, None, None, true, Some(&ai_url)).await;
  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();
  let _ = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "Invigilator".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "Buccaneer".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: Some(callisto::ship::Team::Red),
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    }),
  )
  .await;

  let _ = rpc(
    &mut stream,
    RequestMsg::SetShipController(callisto::payloads::SetShipController {
      ship_name: "Invigilator".to_string(),
      controller: callisto::ship::Controller::Ai,
    }),
  )
  .await;
  let crew = next_call(&mut calls_rx).await.expect("the AI service was asked to crew");
  assert!(crew.starts_with("/crew "), "{crew}");
  assert!(
    crew.contains(r#""side":"Red""#) && crew.contains(r#""ships":["Invigilator"]"#),
    "{crew}"
  );

  let _ = rpc(
    &mut stream,
    RequestMsg::SetShipController(callisto::payloads::SetShipController {
      ship_name: "Invigilator".to_string(),
      controller: callisto::ship::Controller::Human,
    }),
  )
  .await;
  let release = next_call(&mut calls_rx).await.expect("the AI service was released");
  assert!(
    release.starts_with("/release ") && release.contains(r#""side":"Red""#),
    "{release}"
  );
  send_quit(&mut stream).await;
}

/// The ships chosen for the AI on the new-game screen are crewed by it as
/// soon as the game starts, by side, and no other ship is.
#[test_log::test(tokio::test)]
async fn integration_new_game_hands_the_chosen_ships_to_the_ai() {
  callisto::ship::config_test_ship_templates().await;
  let (ai_url, mut calls_rx) = fake_ai_service().await;
  let port = get_next_port();
  let _server = spawn_server_full(port, true, None, None, None, true, Some(&ai_url)).await;
  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  let _ = rpc(
    &mut stream,
    RequestMsg::CreateScenario(CreateScenarioMsg {
      name: "thebus_with_ai".to_string(),
      scenario: "thebus.json".to_string(),
      ai_ships: Some(vec!["HMS Executor".to_string()]),
    }),
  )
  .await;
  let crew = next_call(&mut calls_rx).await.expect("the AI service was asked to crew");
  assert!(
    crew.starts_with("/crew ") && crew.contains(r#""side":"Blue""#) && crew.contains(r#""ships":["HMS Executor"]"#),
    "{crew}"
  );
  assert_eq!(another_call_soon(&mut calls_rx).await, None, "only Blue was handed to the AI");
}

/// A game nobody is playing lets its AI crews go: when the last person's
/// connection closes, the AI service is told to release the side, so a game
/// left to its AI crews does not play on for ever.
#[test_log::test(tokio::test)]
async fn integration_the_last_person_leaving_releases_the_ai() {
  callisto::ship::config_test_ship_templates().await;
  let (ai_url, mut calls_rx) = fake_ai_service().await;
  let port = get_next_port();
  let _server = spawn_server_full(port, true, None, None, None, true, Some(&ai_url)).await;
  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  let _ = rpc(
    &mut stream,
    RequestMsg::CreateScenario(CreateScenarioMsg {
      name: "thebus_left_alone".to_string(),
      scenario: "thebus.json".to_string(),
      ai_ships: Some(vec!["HMS Executor".to_string()]),
    }),
  )
  .await;
  let crew = next_call(&mut calls_rx).await.expect("the AI service was asked to crew");
  assert!(crew.starts_with("/crew "), "{crew}");

  stream.close(None).await.unwrap();
  let release = next_call(&mut calls_rx)
    .await
    .expect("the AI service was told to release the side");
  assert!(
    release.starts_with("/release ") && release.contains(r#""side":"Blue""#),
    "{release}"
  );
}

/// The last person exiting a game releases its AI crews at once, though they
/// stay connected, so that the game empties and can expire.
#[test_log::test(tokio::test)]
async fn integration_the_last_person_exiting_releases_the_ai() {
  callisto::ship::config_test_ship_templates().await;
  let (ai_url, mut calls_rx) = fake_ai_service().await;
  let port = get_next_port();
  let _server = spawn_server_full(port, true, None, None, None, true, Some(&ai_url)).await;
  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  let _ = rpc(
    &mut stream,
    RequestMsg::CreateScenario(CreateScenarioMsg {
      name: "thebus_exited".to_string(),
      scenario: "thebus.json".to_string(),
      ai_ships: Some(vec!["HMS Executor".to_string()]),
    }),
  )
  .await;
  let crew = next_call(&mut calls_rx).await.expect("the AI service was asked to crew");
  assert!(crew.starts_with("/crew "), "{crew}");

  let mut service = open_socket(port).await.unwrap();
  let accepted = rpc(
    &mut service,
    RequestMsg::ServiceLogin(callisto::payloads::ServiceLoginMsg {
      token: TEST_SERVICE_TOKEN.to_string(),
    }),
  )
  .await;
  assert!(matches!(accepted, ResponseMsg::AuthResponse(_)), "got {accepted:?}");
  drain_initialization_messages(&mut service).await;
  let joined = rpc(
    &mut service,
    RequestMsg::JoinScenario(JoinScenarioMsg {
      scenario_name: "thebus_exited".to_string(),
    }),
  )
  .await;
  assert!(matches!(joined, ResponseMsg::JoinedScenario(_)), "got {joined:?}");

  let _ = rpc(&mut stream, RequestMsg::Exit).await;
  let release = next_call(&mut calls_rx)
    .await
    .expect("the AI service was told to release the side");
  assert!(
    release.starts_with("/release ") && release.contains(r#""side":"Blue""#),
    "{release}"
  );

  // Orders the crew had already sent do not bring it back.
  service
    .send(serde_json::to_string(&RequestMsg::EntitiesRequest).unwrap().into())
    .await
    .unwrap();
  assert_eq!(another_call_soon(&mut calls_rx).await, None);
  send_quit(&mut stream).await;
}

/// Exiting tells those still in the game who is left, and nobody else.
#[test_log::test(tokio::test)]
async fn integration_an_exit_is_shown_to_those_still_playing() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;
  let mut stays = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stays).await.unwrap();
  test_create_scenario(&mut stays).await.unwrap();
  let mut leaves = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut leaves).await.unwrap();
  test_join_scenario(&mut leaves).await.unwrap();
  let mut lobby = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut lobby).await.unwrap();
  let _ = messages_until_quiet(&mut stays).await;

  let _ = rpc(&mut leaves, RequestMsg::Exit).await;
  let players: Vec<usize> = messages_until_quiet(&mut stays)
    .await
    .iter()
    .filter_map(|message| match message {
      ResponseMsg::Users(users) => Some(users.len()),
      _ => None,
    })
    .collect();
  assert_eq!(players, [1]);
  let seen = messages_until_quiet(&mut lobby).await;
  assert!(!seen.iter().any(|message| matches!(message, ResponseMsg::Users(_))), "{seen:?}");
  send_quit(&mut stays).await;
}

/// Two tabs in one game share a place in it. Exiting in one keeps the place
/// for the other, which finds it again after losing its connection.
#[cfg(feature = "no_tls_upgrade")]
#[test_log::test(tokio::test)]
async fn integration_exiting_in_one_tab_keeps_the_place_of_the_other() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;
  let mut first = open_tab(port).await;
  let _ = test_authenticate(&mut first).await.unwrap();
  test_create_scenario(&mut first).await.unwrap();
  let mut second = open_tab(port).await;
  assert_eq!(scenario_resumed(&mut second).await.as_deref(), Some("test_scenario"));

  let _ = rpc(&mut first, RequestMsg::Exit).await;
  // Reading is what answers the server's ping.
  let _ = messages_until_quiet(&mut second).await;
  drop(second);
  let mut second = open_tab(port).await;
  assert_eq!(scenario_resumed(&mut second).await.as_deref(), Some("test_scenario"));

  // Exiting in the last tab does give the place up.
  let _ = rpc(&mut second, RequestMsg::Exit).await;
  let mut third = open_tab(port).await;
  assert_eq!(scenario_resumed(&mut third).await, None);
  send_quit(&mut third).await;
}

/// An old connection whose network has gone is not another tab: its player's
/// exit gives their place up, though the server still holds the connection.
#[cfg(feature = "no_tls_upgrade")]
#[test_log::test(tokio::test)]
async fn integration_a_dead_connection_does_not_keep_a_place() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;
  // Never read from again, so it answers no ping.
  let mut dead = open_tab(port).await;
  let _ = test_authenticate(&mut dead).await.unwrap();
  test_create_scenario(&mut dead).await.unwrap();
  let mut other = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut other).await.unwrap();
  test_join_scenario(&mut other).await.unwrap();

  let mut back = open_tab(port).await;
  assert_eq!(scenario_resumed(&mut back).await.as_deref(), Some("test_scenario"));
  let _ = messages_until_quiet(&mut other).await;
  let _ = rpc(&mut back, RequestMsg::Exit).await;
  let players = messages_until_quiet(&mut other)
    .await
    .into_iter()
    .rev()
    .find_map(|message| match message {
      ResponseMsg::Users(users) => Some(users.len()),
      _ => None,
    });
  assert_eq!(players, Some(1));
  let mut again = open_tab(port).await;
  assert_eq!(scenario_resumed(&mut again).await, None);
  drop(dead);
  send_quit(&mut other).await;
}

/// Connect as one more tab of the same browser: with a fixed session cookie.
#[cfg(feature = "no_tls_upgrade")]
async fn open_tab(port: u16) -> MyWebSocket {
  use tokio_tungstenite::tungstenite::client::IntoClientRequest;
  let mut request = format!("ws://{SERVER_ADDRESS}:{port}/ws").into_client_request().unwrap();
  request
    .headers_mut()
    .insert("Cookie", "callisto-session-key=one-browser".parse().unwrap());
  connect_async(request).await.unwrap().0
}

/// The game a reconnecting player is put back in, if any. Reads everything
/// they are sent on connecting.
#[cfg(feature = "no_tls_upgrade")]
async fn scenario_resumed(stream: &mut MyWebSocket) -> Option<String> {
  messages_until_quiet(stream)
    .await
    .into_iter()
    .find_map(|message| match message {
      ResponseMsg::AuthResponse(auth) => Some(auth.scenario),
      _ => None,
    })
    .expect("a returning player is logged in")
}

/// Every message sent to `stream`, answering any pings, until nothing has come for half a second.
async fn messages_until_quiet(stream: &mut MyWebSocket) -> Vec<ResponseMsg> {
  let mut messages = vec![];
  while let Ok(Some(Ok(message))) = timeout(Duration::from_millis(500), stream.next()).await {
    if message.is_text() {
      messages.push(serde_json::from_str(message.to_text().unwrap()).unwrap());
    }
  }
  messages
}

/// A server with no AI service offers no AI crews: the scenario list says
/// so, and a ship chosen for the AI on the new-game screen is crewed by
/// people instead, so cannot be handed to the AI afterwards either.
#[test_log::test(tokio::test)]
async fn integration_no_ai_service_means_no_ai_crews() {
  callisto::ship::config_test_ship_templates().await;
  let port = get_next_port();
  let _server = spawn_server_full(port, true, None, None, None, true, None).await;
  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  let reply = rpc(
    &mut stream,
    RequestMsg::CreateScenario(CreateScenarioMsg {
      name: "thebus_no_ai".to_string(),
      scenario: "thebus.json".to_string(),
      ai_ships: Some(vec!["HMS Executor".to_string()]),
    }),
  )
  .await;
  // Creating replies with the join, then the scenario list.
  let mut replies = vec![reply];
  while !replies.iter().any(|reply| matches!(reply, ResponseMsg::Scenarios(_))) && replies.len() < 6 {
    let Ok(Ok(Some(Ok(next)))) = tokio::time::timeout(Duration::from_secs(5), stream.next())
      .await
      .map(Ok::<_, ()>)
    else {
      break;
    };
    replies.push(serde_json::from_str::<ResponseMsg>(next.to_text().unwrap()).unwrap());
  }
  assert!(
    replies
      .iter()
      .any(|reply| matches!(reply, ResponseMsg::Scenarios(list) if !list.ai_crews)),
    "the scenario list says there is no AI: {replies:?}"
  );
  let handover = rpc(
    &mut stream,
    RequestMsg::SetShipController(callisto::payloads::SetShipController {
      ship_name: "HMS Executor".to_string(),
      controller: callisto::ship::Controller::Ai,
    }),
  )
  .await;
  let mut replies = vec![handover];
  while !replies.iter().any(|reply| matches!(reply, ResponseMsg::Error(_))) && replies.len() < 6 {
    let Ok(Ok(Some(Ok(next)))) = tokio::time::timeout(Duration::from_secs(5), stream.next())
      .await
      .map(Ok::<_, ()>)
    else {
      break;
    };
    replies.push(serde_json::from_str::<ResponseMsg>(next.to_text().unwrap()).unwrap());
  }
  assert!(
    replies
      .iter()
      .any(|reply| matches!(reply, ResponseMsg::Error(text) if text.contains("AI crews are not available"))),
    "the handover is refused: {replies:?}"
  );
}

/// The entities sent after a request, skipping anything else on the way.
async fn entities_after(stream: &mut MyWebSocket) -> Box<callisto::entity::Entities> {
  loop {
    if let ResponseMsg::EntityResponse(entities) = next_response_with_timeout(stream, Duration::from_secs(5)).await {
      return entities;
    }
  }
}

/// Ships put in a squadron carry it on the wire, a squadron is capped and
/// stays within its team, and a ship that changes team leaves her squadron.
#[tokio::test]
async fn integration_squadrons() {
  callisto::ship::config_test_ship_templates().await;
  let port = get_next_port();
  let _server = spawn_test_server(port).await;
  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();
  for name in ["Lance 1", "Lance 2"] {
    let _ = rpc(
      &mut stream,
      RequestMsg::AddShip(AddShipMsg {
        name: name.to_string(),
        position: [0.0, 0.0, 0.0].into(),
        velocity: [0.0, 0.0, 0.0].into(),
        design: "Buccaneer".to_string(),
        crew: None,
        weapons: None,
        magazine: None,
        active_sensors: None,
        transmitting: None,
        team: Some(callisto::ship::Team::Blue),
        contacts: None,
        features_on: None,
        controller: None,
        orders: None,
        software: None,
        aboard: None,
        reserve: None,
      }),
    )
    .await;
    let _ = entities_after(&mut stream).await;
  }

  let reply = rpc(
    &mut stream,
    RequestMsg::SetSquadron(callisto::payloads::SetSquadron {
      ships: vec!["Lance 1".to_string(), "Lance 2".to_string()],
      squadron: Some("Lance".to_string()),
    }),
  )
  .await;
  assert!(matches!(reply, ResponseMsg::SimpleMsg(_)), "{reply:?}");
  let entities = entities_after(&mut stream).await;
  let squadron = |entities: &callisto::entity::Entities, ship: &str| entities.ships.get(ship).unwrap().squadron.clone();
  assert_eq!(squadron(&entities, "Lance 1").as_deref(), Some("Lance"));
  assert_eq!(squadron(&entities, "Lance 2").as_deref(), Some("Lance"));

  let _ = rpc(
    &mut stream,
    RequestMsg::SetShipTeam(callisto::payloads::SetShipTeam {
      ship_name: "Lance 2".to_string(),
      team: Some(callisto::ship::Team::Red),
    }),
  )
  .await;
  let entities = entities_after(&mut stream).await;
  assert_eq!(squadron(&entities, "Lance 2"), None, "she left her squadron with her team");
  assert_eq!(squadron(&entities, "Lance 1").as_deref(), Some("Lance"));

  // Across teams is refused.
  let reply = rpc(
    &mut stream,
    RequestMsg::SetSquadron(callisto::payloads::SetSquadron {
      ships: vec!["Lance 1".to_string(), "Lance 2".to_string()],
      squadron: Some("Mixed".to_string()),
    }),
  )
  .await;
  assert!(matches!(reply, ResponseMsg::Error(_)), "{reply:?}");
  send_quit(&mut stream).await;
}

/// A Reload goes over the wire like any other order, is queued beside the
/// mount's others, and is reported when the round resolves -- here refused,
/// since a ship fresh from the yard has nothing to reload.
#[tokio::test]
async fn integration_reload_action() {
  let port = get_next_port();
  let _server = spawn_test_server(port).await;

  let mut stream = open_socket(port).await.unwrap();
  let _cookie = test_authenticate(&mut stream).await.unwrap();
  test_create_scenario(&mut stream).await.unwrap();
  callisto::ship::config_test_ship_templates().await;

  let message = rpc(
    &mut stream,
    RequestMsg::AddShip(AddShipMsg {
      name: "ship1".to_string(),
      position: [0.0, 0.0, 0.0].into(),
      velocity: [0.0, 0.0, 0.0].into(),
      design: "System Defense Boat".to_string(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: Some(vec![]),
      aboard: None,
      reserve: None,
    }),
  )
  .await;
  assert!(matches!(message, ResponseMsg::SimpleMsg(msg) if msg == "Add ship action executed"));
  drain_entity_response(&mut stream).await;

  let reload = vec![(
    "ship1".to_string(),
    vec![ShipAction::ReloadAction {
      weapon_id: 1,
      warhead: None,
    }],
  )];
  let _response = rpc(&mut stream, RequestMsg::ModifyActions(reload)).await;
  let ResponseMsg::EntityResponse(entities) = drain_entity_response(&mut stream).await else {
    panic!("Expected EntityResponse");
  };
  assert!(
    entities.actions.iter().any(|(name, actions)| name == "ship1"
      && actions.contains(&ShipAction::ReloadAction {
        weapon_id: 1,
        warhead: None
      })),
    "the Reload is queued: {:?}",
    entities.actions
  );

  let ResponseMsg::Effects(effects) = rpc(&mut stream, RequestMsg::Update).await else {
    panic!("Improper response to update request received.");
  };
  let lines: Vec<String> = effects.effects.iter().map(EffectMsg::rendered).collect();
  assert!(
    lines
      .iter()
      .any(|line| line.contains("mount 2") && line.contains("already full")),
    "{lines:#?}"
  );
  let ResponseMsg::EntityResponse(entities) = drain_entity_response(&mut stream).await else {
    panic!("Expected EntityResponse");
  };
  assert!(entities.actions.is_empty(), "a Reload is one round's work");

  send_quit(&mut stream).await;
}

/// A stand-in AI service that plays its crew over the backend's `/crew`
/// connection: it logs in and joins the game with binary frames, as the real
/// crew does, and reports how far it got.
async fn tunnelling_ai_service() -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
  use callisto::payloads::ServiceLoginMsg;
  use tokio_tungstenite::tungstenite::Message;
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let ai_url = format!("http://{}", listener.local_addr().unwrap());
  let (report, reports) = tokio::sync::mpsc::unbounded_channel::<String>();
  tokio::spawn(async move {
    let Ok((stream, _)) = listener.accept().await else {
      return;
    };
    let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else {
      return;
    };
    let mut scenario = String::new();
    let send = |request: &RequestMsg| Message::Binary(serde_json::to_vec(request).unwrap().into());
    while let Some(Ok(message)) = socket.next().await {
      match message {
        Message::Text(side) => {
          let side: serde_json::Value = serde_json::from_str(&side).unwrap();
          scenario = side["scenario_id"].as_str().unwrap_or_default().to_string();
          let login = RequestMsg::ServiceLogin(ServiceLoginMsg {
            token: TEST_SERVICE_TOKEN.to_string(),
          });
          let _ = socket.send(send(&login)).await;
        }
        Message::Binary(bytes) => match serde_json::from_slice::<ResponseMsg>(&bytes) {
          Ok(ResponseMsg::AuthResponse(_)) => {
            let _ = report.send("logged in".to_string());
            let join = RequestMsg::JoinScenario(JoinScenarioMsg {
              scenario_name: scenario.clone(),
            });
            let _ = socket.send(send(&join)).await;
          }
          Ok(ResponseMsg::JoinedScenario(_)) => {
            let _ = report.send("joined".to_string());
          }
          Ok(ResponseMsg::Error(error)) => {
            let _ = report.send(format!("error {error}"));
          }
          _ => {}
        },
        Message::Close(_) => break,
        _ => {}
      }
    }
  });
  (ai_url, reports)
}

/// The AI's crew plays over the connection the backend holds to the AI
/// service, which the backend relays to itself -- with TLS or without -- so
/// it cannot land on another instance.
#[test_log::test(tokio::test)]
async fn integration_a_crew_plays_over_the_tunnel() {
  callisto::ship::config_test_ship_templates().await;
  let (ai_url, mut reports) = tunnelling_ai_service().await;
  let port = get_next_port();
  let _server = spawn_server_full(port, true, None, None, None, true, Some(&ai_url)).await;
  let mut stream = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut stream).await.unwrap();
  let _ = rpc(
    &mut stream,
    RequestMsg::CreateScenario(CreateScenarioMsg {
      name: "thebus_tunnelled".to_string(),
      scenario: "thebus.json".to_string(),
      ai_ships: Some(vec!["HMS Executor".to_string()]),
    }),
  )
  .await;
  assert_eq!(next_call(&mut reports).await.as_deref(), Some("logged in"));
  assert_eq!(
    next_call(&mut reports).await.as_deref(),
    Some("joined"),
    "the crew joined the game over the tunnel"
  );
}

/// A plain HTTP request -- a crawler, a browser opening the URL -- gets a
/// reply rather than a dropped connection, which Cloud Run would count as a
/// failing instance.
#[cfg(feature = "no_tls_upgrade")]
#[test_log::test(tokio::test)]
async fn integration_a_plain_http_request_is_answered() {
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  let port = get_next_port();
  let _server = spawn_server(port, true, None, None, true).await;
  // Waits for the server to be up.
  let _ = open_socket(port).await.unwrap();
  let mut plain = TcpStream::connect((SERVER_ADDRESS, port)).await.unwrap();
  plain
    .write_all(b"GET / HTTP/1.1\r\nHost: callisto\r\nUser-Agent: crawler\r\n\r\n")
    .await
    .unwrap();
  let mut reply = String::new();
  timeout(Duration::from_secs(5), plain.read_to_string(&mut reply))
    .await
    .expect("no reply")
    .unwrap();
  assert!(reply.starts_with("HTTP/1.1 426"), "{reply}");
}

/// A message longer than the server takes ends the connection that sent it,
/// and nobody else's.
#[test_log::test(tokio::test)]
async fn integration_too_long_a_message_ends_only_its_own_connection() {
  let port = get_next_port();
  let _server = spawn_server(port, true, None, None, true).await;
  let mut sender = open_socket(port).await.unwrap();
  let mut other = open_socket(port).await.unwrap();
  let _ = test_authenticate(&mut other).await.unwrap();

  let long = "x".repeat(callisto::limits::MAX_MESSAGE_BYTES + 1);
  // The server may hang up before it has all been sent.
  let _ = sender.send(tokio_tungstenite::tungstenite::Message::Text(long.into())).await;
  let ended = async {
    while let Some(Ok(message)) = sender.next().await {
      if message.is_close() {
        break;
      }
    }
  };
  timeout(Duration::from_secs(10), ended)
    .await
    .expect("still connected after too long a message");

  let answer = timeout(Duration::from_secs(10), rpc(&mut other, RequestMsg::DesignTemplateRequest)).await;
  assert!(matches!(answer, Ok(ResponseMsg::DesignTemplateResponse(_))));
}
