// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::boxed::Box;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{Receiver, UnboundedReceiver};
use futures::select;
use futures::{stream::FuturesUnordered, FutureExt, SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::{error::Error, Message};
use tokio_tungstenite::tungstenite::{Bytes, Utf8Bytes};
use tokio_tungstenite::WebSocketStream;

#[cfg(not(feature = "no_tls_upgrade"))]
use tokio_rustls::server::TlsStream;

use dyn_clone::clone_box;

use crate::authentication::{Authenticator, UserDirectory};

use crate::ai_service::{plan_calls, sides_of, AiServiceClient, Sides};
use crate::entity::{Entities, MetaData};
use crate::helm;
use crate::payloads::{
  AuthResponse, EffectsMsg, RequestMsg, ResponseMsg, SaveScenarioMsg, ScenarioLoadErrorMsg, ScenariosMsg,
};
use crate::player::PlayerManager;
use crate::server::{Dice, GameTable, Server};
use crate::service_auth::ServiceAuth;
use crate::ship::{get_designs, Controller};
use crate::{
  get_scenario_failures_snapshot, get_scenarios_snapshot, read_local_or_cloud_file, replace_scenarios,
  write_local_or_cloud_file,
};
use crate::{LOGOUT, LOG_AUTH_RESULT, LOG_FILE_USE};

#[cfg(feature = "no_tls_upgrade")]
type SubStream = TcpStream;
#[cfg(not(feature = "no_tls_upgrade"))]
type SubStream = TlsStream<TcpStream>;

#[allow(unused_imports)]
use crate::{debug, error, info, warn, LOG_SCENARIO_ACTIVITY};
use tracing::{event, Level};

pub struct Processor {
  connection_receiver: Receiver<(WebSocketStream<SubStream>, String, Option<String>)>,
  reload_receiver: UnboundedReceiver<ReloadNotification>,
  auth_template: Box<dyn Authenticator>,
  session_keys: Arc<Mutex<HashMap<String, Option<String>>>>,
  /// Every running game and who is in it.
  games: GameTable,

  // Unchanging value with directory for all scenarios.
  scenario_dir: String,

  /// Shared user-directory cell. Mirrors the one inside the auth template so
  /// kick-on-reload can read the latest blacklist without going through an
  /// authenticator clone.
  directory_handle: Arc<RwLock<Arc<UserDirectory>>>,

  // Test mode is here as its an aspect of the entire server (mostly how we authenticate)
  // not a particular scenario.
  test_mode: bool,
  reload_notifications_enabled: bool,
  /// What this backend accepts from a service logging in.
  service_auth: ServiceAuth,
  /// Where to ask for AI crews, if anywhere.
  ai_service: Option<AiServiceClient>,
  /// What the AI service was last told it is crewing, by scenario.
  ai_sides: HashMap<String, Sides>,
  /// Where to record every game played, if anywhere.
  game_log_dir: Option<String>,
}

/// One client's socket, as the processor uses it: messages read from it
/// directly, and messages sent to it queued for a task of its own to write.
///
/// The queue is the point. Sending straight to the socket made the processor
/// wait on the slowest reader: a client not reading -- an AI crew waiting on
/// its model, or anyone on a bad connection -- filled its socket, the next
/// broadcast to it blocked, and every game on the server stopped until it
/// read again. Now only that client falls behind, and when it does it is
/// sent the latest world rather than every one it missed.
struct Link {
  reader: futures::stream::SplitStream<WebSocketStream<SubStream>>,
  outbox: futures::channel::mpsc::UnboundedSender<Message>,
}

impl Link {
  fn new(stream: WebSocketStream<SubStream>) -> Self {
    let (mut sink, reader) = stream.split();
    let (outbox, mut queued) = futures::channel::mpsc::unbounded::<Message>();
    tokio::spawn(async move {
      while let Some(first) = queued.next().await {
        // Everything waiting, sent in order, but of the world updates among
        // it only the last: the ones before it are already out of date.
        let mut batch = vec![first];
        while let Some(Some(more)) = queued.next().now_or_never() {
          batch.push(more);
        }
        let last_world = batch.iter().rposition(is_world_update);
        for (i, message) in batch.into_iter().enumerate() {
          if is_world_update(&message) && Some(i) != last_world {
            continue;
          }
          let closing = matches!(message, Message::Close(_));
          if sink.send(message).await.is_err() || closing {
            return;
          }
        }
      }
    });
    Link { reader, outbox }
  }

  /// The next message from the client.
  async fn next(&mut self) -> Option<Result<Message, Error>> {
    self.reader.next().await
  }

  /// Queue a message for the client; an error only if its writer has gone.
  /// Ready at once -- nothing waits on the client -- but a future, so it
  /// reads like the socket it stands in for.
  fn send(&mut self, message: Message) -> std::future::Ready<Result<(), LinkClosed>> {
    std::future::ready(self.outbox.unbounded_send(message).map_err(|_| LinkClosed))
  }

  /// Queue the close, after whatever is already queued.
  fn close(
    &mut self, frame: Option<tokio_tungstenite::tungstenite::protocol::CloseFrame>,
  ) -> std::future::Ready<Result<(), LinkClosed>> {
    self.send(Message::Close(frame))
  }
}

/// A client's writer has stopped: its socket is closed.
#[derive(Debug)]
struct LinkClosed;

/// Whether a message to a client is a whole world update, which a newer one
/// makes redundant.
fn is_world_update(message: &Message) -> bool {
  matches!(message, Message::Text(text) if text.as_str().starts_with("{\"EntityResponse\""))
}

struct Connection {
  /// Who is on this connection, and the game they are in.
  player: PlayerManager,
  stream: Link,
  /// When this connection last did something that was not a keepalive.
  ///
  /// Keepalives are excluded deliberately: the client sends one every minute
  /// whether anyone is at the keyboard or not, so counting them would mean no
  /// connection was ever idle and the whole check would do nothing.
  last_active: Instant,
}

/// How long a connection may go without doing anything before it counts as
/// idle. Generous, because being wrong disconnects someone mid-thought and the
/// cost of waiting is only a little more Cloud Run time.
const IDLE_TIMEOUT: Duration = Duration::from_mins(30);

/// How often idleness is checked. Not a timeout in itself — a connection is
/// only ever dropped once it has actually been quiet for `IDLE_TIMEOUT`.
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(60);

/// Whether every connection has been quiet for longer than `timeout`.
///
/// All of them, not any: one person still playing keeps the whole table alive,
/// including the tabs of people who have wandered off. The point is only to let
/// Cloud Run scale to zero when nobody is using it, rather than to police
/// individual connections — and a scenario with one active player is in use.
///
/// An empty list is not idle: there is nothing to disconnect, and the service
/// will scale down on its own.
fn all_connections_idle(last_active: &[Instant], now: Instant, timeout: Duration) -> bool {
  !last_active.is_empty() && last_active.iter().all(|t| now.duration_since(*t) >= timeout)
}

/// List the games that a person is connected to. The AI service's crews are
/// not people: a game left to them is not being played.
///
/// # Arguments
/// * `connections` - Every live connection.
///
/// # Returns
/// The ids of the games.
fn attended_games(connections: &[Connection]) -> HashSet<&str> {
  connections
    .iter()
    .filter(|connection| !connection.player.is_service())
    .filter_map(|connection| connection.player.server.as_deref().map(Server::get_id))
    .collect()
}

#[derive(Debug, Clone, Copy)]
pub enum ReloadNotification {
  Scenarios,
  ShipTemplates,
  /// External edit to the authorized-users file (CLI script or direct GCS
  /// poke). Triggers a reload of the directory cell and a kick-on-reload
  /// pass over open connections.
  AuthorizedUsers,
}

type IncomingConnection = (WebSocketStream<SubStream>, String, Option<String>);

enum IdleProcessorEvent {
  Connection(Option<Box<IncomingConnection>>),
  Reload(Option<ReloadNotification>),
}

enum ActiveProcessorEvent {
  Connection(Option<Box<IncomingConnection>>),
  Reload(Option<ReloadNotification>),
  Message(Option<(usize, Option<Result<Message, Error>>)>),
  /// Time to see whether everyone has wandered off.
  IdleCheck,
}

/// The prefix the scenario builder gives the sessions it creates. Mirrors
/// `SCENARIO_BUILDER_PREFIX` in the frontend's `ScenarioManager.tsx`.
pub const SCENARIO_BUILDER_PREFIX: &str = "SCENARIO-";

/// Whether a scenario session is the builder's rather than a game.
#[must_use]
pub fn is_scenario_builder(scenario_id: &str) -> bool {
  scenario_id.starts_with(SCENARIO_BUILDER_PREFIX)
}

/// The prefix of the builder sessions the tutorial starts: a builder session,
/// marked as the tutorial's. Mirrors `TUTORIAL_BUILDER_PREFIX` in the
/// frontend's `ScenarioManager.tsx`.
pub const TUTORIAL_BUILDER_PREFIX: &str = "SCENARIO-$TUTORIAL-";

/// Whether a builder session is the tutorial's. Saving from one checks the
/// scenario and answers as a save does, but writes nothing: the player types
/// the name, and a practice save must never become a real scenario.
#[must_use]
pub fn is_tutorial_builder(scenario_id: &str) -> bool {
  scenario_id.starts_with(TUTORIAL_BUILDER_PREFIX)
}

/// Why a save may not replace the file already at `full_path`, if it may
/// not: someone else owns it, or the player has not said to overwrite it.
async fn refuse_to_overwrite(full_path: &str, user_email: &str, force_overwrite: bool) -> Option<ResponseMsg> {
  // Only the owner is read, so the file needs no ship templates to parse.
  #[derive(serde::Deserialize)]
  struct ExistingMeta {
    #[serde(default)]
    metadata: MetaData,
  }

  let existing_bytes = read_local_or_cloud_file(full_path).await.ok()?;
  let existing = serde_json::from_slice::<ExistingMeta>(&existing_bytes).ok()?;
  let existing_owner = existing.metadata.owner;
  // Empty owner = pre-ownership scenario; treat as orphaned and allow takeover.
  if !existing_owner.is_empty() && existing_owner != user_email {
    return Some(ResponseMsg::Error(format!("NOT_OWNER:{existing_owner}")));
  }
  if !force_overwrite {
    return Some(ResponseMsg::Error("SCENARIO_EXISTS".to_string()));
  }
  None
}

impl Processor {
  /// Build a new processor.
  #[must_use]
  pub fn new(
    connection_receiver: Receiver<(WebSocketStream<SubStream>, String, Option<String>)>,
    reload_receiver: UnboundedReceiver<ReloadNotification>, auth_template: Box<dyn Authenticator>,
    session_keys: Arc<Mutex<HashMap<String, Option<String>>>>, scenario_dir: &str, test_mode: bool,
    directory_handle: Arc<RwLock<Arc<UserDirectory>>>,
  ) -> Self {
    // Clean up scenario_dir so that it does not have a trailing slash.
    let scenario_dir = scenario_dir.trim_end_matches('/').to_string();

    Processor {
      connection_receiver,
      reload_receiver,
      auth_template,
      session_keys,
      games: GameTable::new(),
      scenario_dir,
      directory_handle,
      test_mode,
      reload_notifications_enabled: true,
      service_auth: ServiceAuth::default(),
      ai_service: None,
      ai_sides: HashMap::new(),
      game_log_dir: None,
    }
  }

  /// Ask this AI service to crew AI-controlled ships. Without it, an AI ship
  /// sits uncrewed.
  #[must_use]
  pub fn with_ai_service(mut self, ai_service: Option<AiServiceClient>) -> Self {
    self.ai_service = ai_service;
    self
  }

  /// Record every game played in `dir`: see [`crate::game_log`].
  #[must_use]
  pub fn with_game_log_dir(mut self, dir: Option<String>) -> Self {
    self.game_log_dir = dir.filter(|dir| !dir.is_empty());
    self
  }

  /// Whether this player's game offers AI crews. Every game does: the AI
  /// plays with the trained network, which costs next to nothing. Where a
  /// game does not, the client shows no AI controls and the server refuses
  /// any order to hand a ship to the AI.
  fn ai_crews_shown(&self, player: &PlayerManager) -> bool {
    self.ai_service.is_some() && player.server.as_ref().is_some_and(|server| server.ai_enabled())
  }

  /// Whether this user may use AI that calls a language model, by the users
  /// file as it stands now. The trained network needs no permission; this is
  /// kept, and sent to the client, for model-backed features.
  fn may_use_ai(&self, email: &str) -> bool {
    self
      .directory_handle
      .read()
      .expect("(may_use_ai) directory lock poisoned")
      .may_use_ai(email)
  }

  /// A connection has gone. A person's seat waits for them to reconnect, but
  /// a service's never does: the AI service does not come back for a crew it
  /// has released. So a service leaves its game.
  ///
  /// # Arguments
  /// * `leaving` - The connection that has gone.
  /// * `connections` - Every connection that is left.
  async fn leave_if_service(&mut self, leaving: &Connection, connections: &mut [Connection]) {
    if !leaving.player.is_service() {
      return;
    }
    if let (Some(server), Some(session_key)) = (&leaving.player.server, leaving.player.get_session_key()) {
      self.leave_game(server, &session_key, connections).await;
    }
  }

  /// Give up a player's place in a game, and send those still in it the list of
  /// players without them.
  ///
  /// Browser tabs share one session key, and so one place. Another connection
  /// with the key may be a second tab, or an old connection whose network has
  /// gone, and only a ping tells them apart. The place is given up either way,
  /// and [`Self::reclaim_place`] puts it back when a tab answers.
  ///
  /// # Arguments
  /// * `server` - The game.
  /// * `session_key` - The session key of the player leaving.
  /// * `connections` - Every live connection. The one leaving must no longer
  ///   be in the game.
  async fn leave_game(&mut self, server: &Arc<Server>, session_key: &str, connections: &mut [Connection]) {
    let mut pinged = false;
    for connection in connections.iter_mut().filter(|c| {
      c.player.server.as_ref() == Some(server) && c.player.get_session_key().as_deref() == Some(session_key)
    }) {
      pinged |= connection.stream.send(Message::Ping(Bytes::new())).await.is_ok();
    }
    if pinged {
      self.games.set_aside(server.get_id(), session_key);
    } else {
      self.games.remove(server.get_id(), session_key);
    }
    self.send_users(server, connections).await;
  }

  /// A connection has answered a ping, so it is alive. Put its player back in
  /// the place that another of their tabs gave up, if there is one.
  ///
  /// # Arguments
  /// * `index` - Which of the connections answered.
  /// * `connections` - Every live connection.
  async fn reclaim_place(&mut self, index: usize, connections: &mut [Connection]) {
    let Some(player) = connections.get(index).map(|connection| &connection.player) else {
      return;
    };
    let (Some(server), Some(session_key)) = (player.server.clone(), player.get_session_key()) else {
      return;
    };
    if self.games.reclaim(server.get_id(), &session_key) {
      self.send_users(&server, connections).await;
    }
  }

  /// Send everyone in a game the list of its players.
  ///
  /// # Arguments
  /// * `server` - The game.
  /// * `connections` - Every live connection.
  async fn send_users(&self, server: &Arc<Server>, connections: &mut [Connection]) {
    let users = ResponseMsg::Users(self.games.get_user_context(server.get_id()));
    let users = Encoded::new(&users);
    for connection in connections.iter_mut().filter(|c| c.player.server.as_ref() == Some(server)) {
      if let Some(encoded) = users.for_player(&connection.player) {
        if let Err(e) = connection.stream.send(Message::Text(encoded)).await {
          error!("(processor) Failed to send list of players: {e:?}");
        }
      }
    }
  }

  /// The refusal for a player who may not `what` -- someone who is not in a
  /// scenario, or is not its referee while it has one -- or `None` if they may.
  fn refereeing_check(&self, player: &PlayerManager, what: &str) -> Option<Vec<ResponseMsg>> {
    let Some(server) = player.server.as_ref() else {
      return Some(error_msg(format!("Cannot {what} before joining a scenario.")));
    };
    let (own_roles, _) = player.get_roles();
    let refereeing = crate::payloads::is_referee(&own_roles, player.holds_ships());
    (!refereeing && self.games.has_referee(server.get_id())).then(|| error_msg(format!("Only the GM can {what}.")))
  }

  /// Tell the AI service about any change to which ships in this scenario it
  /// should be crewing. Cheap when nothing changed: one pass over the ships.
  ///
  /// Does nothing unless a person is connected to the game. An AI crew's last
  /// orders can arrive after the last person has gone, and must not bring back
  /// the crews that [`Self::release_unattended_ai_crews`] has let go.
  ///
  /// # Arguments
  /// * `server` - The game, or `None` to do nothing.
  /// * `connections` - Every live connection.
  fn reconcile_ai_crews(&mut self, server: Option<&Arc<Server>>, connections: &[Connection]) {
    let (Some(client), Some(server)) = (&self.ai_service, server) else {
      return;
    };
    if !attended_games(connections).contains(server.get_id()) {
      return;
    }
    // A game started without AI crews never asks for any, whatever its ships
    // say: this is the one place the AI service is told to crew a ship.
    if !server.ai_enabled() {
      return;
    }
    let Ok(entities) = server.world() else {
      return;
    };
    let after = sides_of(&entities);
    drop(entities);
    let scenario_id = server.get_id();
    // A scenario being built is not being played: a ship marked AI there is a
    // note for when it is, and an AI crew would only set courses that then get
    // saved into the scenario.
    if is_scenario_builder(scenario_id) {
      return;
    }
    let before = self.ai_sides.get(scenario_id).cloned().unwrap_or_default();
    for call in plan_calls(scenario_id, &before, &after) {
      client.send(call);
    }
    if after.is_empty() {
      self.ai_sides.remove(scenario_id);
    } else {
      self.ai_sides.insert(scenario_id.to_string(), after);
    }
  }

  /// Remove the games nobody is coming back to, let their AI crews go,
  /// and send everyone logged in the shorter list of games.
  ///
  /// # Arguments
  /// * `connections` - Every live connection.
  async fn remove_expired_games(&mut self, connections: &mut [Connection]) {
    let expired = self.games.remove_expired(&attended_games(connections), Instant::now());
    if expired.is_empty() {
      return;
    }
    for scenario_id in &expired {
      self.release_ai_crews(scenario_id);
    }
    let scenarios = ResponseMsg::Scenarios(self.build_scenarios_msg());
    for connection in connections.iter_mut().filter(|c| c.player.validated_user()) {
      send_response(&mut connection.stream, &scenarios, "list without expired games").await;
    }
  }

  /// Tell the AI service to let go of every side it is crewing in a game.
  ///
  /// # Arguments
  /// * `scenario_id` - The game's id.
  fn release_ai_crews(&mut self, scenario_id: &str) {
    if let (Some(client), Some(before)) = (&self.ai_service, self.ai_sides.remove(scenario_id)) {
      for call in plan_calls(scenario_id, &before, &Sides::new()) {
        client.send(call);
      }
    }
  }

  /// A game with no person connected is not being played: its AI crews are
  /// let go now, not once the seats expire. The crews count as members, so
  /// without this a game left to them would never empty and they would play
  /// on for ever. Anyone coming back brings them back with their next
  /// message, through [`Self::reconcile_ai_crews`].
  fn release_unattended_ai_crews(&mut self, connections: &[Connection]) {
    let attended = attended_games(connections);
    let unattended: Vec<String> = self
      .ai_sides
      .keys()
      .filter(|id| !attended.contains(id.as_str()))
      .cloned()
      .collect();
    for scenario_id in unattended {
      info!("(processor) Nobody is playing {scenario_id}; releasing its AI crews.");
      self.release_ai_crews(&scenario_id);
    }
  }

  /// Let services log in. Without this, `ServiceLogin` is refused.
  #[must_use]
  pub fn with_service_auth(mut self, service_auth: ServiceAuth) -> Self {
    self.service_auth = service_auth;
    self
  }
  /// Polls all incoming connections and transmits any messages to
  /// the processing loop.
  ///
  /// The structure here is:
  /// * one thread in [main] that that accepts incoming connections.  It gives up ownership of the connection once established.
  /// * one thread for this [`connection_manager`] that then receives messages from all connections, processes them, and send replies.
  ///
  /// # Arguments
  /// * `entities` - The entities for the server.
  ///
  /// # Panics
  /// If we cannot properly serialize or deserialize a message on the stream.
  #[allow(clippy::implicit_hasher)]
  #[allow(clippy::too_many_lines)]
  pub async fn processor(&mut self) {
    // All the data shared between authenticators.
    let mut connections = Vec::<Connection>::new();

    // An interval rather than a timeout on the select, because a timeout would
    // be reset by every message — and the client sends a keepalive every
    // minute, so it would never fire. An interval ticks regardless of what else
    // the loop is doing.
    let mut idle_check = tokio::time::interval(IDLE_CHECK_INTERVAL);
    // The first tick completes immediately; nothing can be idle yet.
    idle_check.tick().await;

    loop {
      self.remove_expired_games(&mut connections).await;

      // If there are no connections, then we wait for one to come in.
      // Special case as waiting on an empty FuturesUnordered will not wait - just returns None.
      // TODO: Violating DRY here in a big way.  How do I fix it?
      if connections.is_empty() {
        let next_event = if self.reload_notifications_enabled {
          let connection_receiver = &mut self.connection_receiver;
          let reload_receiver = &mut self.reload_receiver;
          select! {
            next_connection = connection_receiver.next() => IdleProcessorEvent::Connection(next_connection.map(Box::new)),
            next_reload = reload_receiver.next() => IdleProcessorEvent::Reload(next_reload),
          }
        } else {
          IdleProcessorEvent::Connection(self.connection_receiver.next().await.map(Box::new))
        };

        match next_event {
          IdleProcessorEvent::Connection(Some(connection)) => {
            let (stream, session_key, email) = *connection;
            let Some(connection) = self.build_connection(email.as_ref(), &session_key, stream, &connections).await
            else {
              continue;
            };
            connections.push(connection);
          }
          IdleProcessorEvent::Connection(None) => {
            warn!("(processor) Connection receiver disconnected.  Exiting.");
            break;
          }
          IdleProcessorEvent::Reload(Some(notification)) => {
            self.handle_reload_notification(&mut connections, notification).await;
          }
          IdleProcessorEvent::Reload(None) => {
            warn!("(processor) Reload notification channel disconnected. Continuing without live reload pushes.");
            self.reload_notifications_enabled = false;
          }
        }
        continue;
      }

      // Create a stream that returns messages from all the connections, along with the index of the connection.
      let mut message_streams = connections
        .iter_mut()
        .enumerate()
        .map(|(i, c)| Box::pin(async move { (i, c.stream.next().await) }))
        .collect::<FuturesUnordered<_>>();
      // Wait on either a new connection or a message from an existing connection, whichever comes first.
      // Return the next message to process if there is one.
      let to_do = if self.reload_notifications_enabled {
        let connection_receiver = &mut self.connection_receiver;
        let reload_receiver = &mut self.reload_receiver;
        select! {
          next_connection = connection_receiver.next() => ActiveProcessorEvent::Connection(next_connection.map(Box::new)),
          next_reload = reload_receiver.next() => ActiveProcessorEvent::Reload(next_reload),
          next_item =  message_streams.next() => ActiveProcessorEvent::Message(next_item),
          _ = Box::pin(idle_check.tick()).fuse() => ActiveProcessorEvent::IdleCheck,
        }
      } else {
        select! {
          next_connection = self.connection_receiver.next() => ActiveProcessorEvent::Connection(next_connection.map(Box::new)),
          next_item =  message_streams.next() => ActiveProcessorEvent::Message(next_item),
          _ = Box::pin(idle_check.tick()).fuse() => ActiveProcessorEvent::IdleCheck,
        }
      };

      drop(message_streams);

      match to_do {
        ActiveProcessorEvent::Connection(Some(connection)) => {
          let (stream, session_key, email) = *connection;
          let Some(connection) = self.build_connection(email.as_ref(), &session_key, stream, &connections).await else {
            continue;
          };
          connections.push(connection);
          debug!("(processor) Added new connection.  Total connections: {}", connections.len());
        }
        ActiveProcessorEvent::Connection(None) => {
          // This is expected when the main thread exits.
          warn!("(processor) Connection receiver disconnected.  This is okay if the server is shutting down.Exiting.");
          break;
        }
        ActiveProcessorEvent::IdleCheck => {
          let last_active: Vec<Instant> = connections.iter().map(|c| c.last_active).collect();
          if all_connections_idle(&last_active, Instant::now(), IDLE_TIMEOUT) {
            info!(
              "(processor) All {} connection(s) idle for {} minutes. Closing them so the service can scale down.",
              connections.len(),
              IDLE_TIMEOUT.as_secs() / 60
            );
            for connection in &mut connections {
              // Best effort: the point is to let the socket go, and a client
              // that has already vanished cannot be told about it.
              let _ = connection.stream.close(None).await;
            }
            connections.clear();
            self.release_unattended_ai_crews(&connections);
          }
        }
        ActiveProcessorEvent::Reload(Some(notification)) => {
          self.handle_reload_notification(&mut connections, notification).await;
        }
        ActiveProcessorEvent::Reload(None) => {
          warn!("(processor) Reload notification channel disconnected. Continuing without live reload pushes.");
          self.reload_notifications_enabled = false;
        }
        ActiveProcessorEvent::Message(Some((index, Some(Ok(Message::Text(text)))))) => {
          debug!("(handle_connection) Received message: {text}");

          // Process the message and return a list of response messages. Also return the server for this player when complete.
          // The returned server is used to limit broadcast messages to only those in the server.
          let (response, incoming_server) = match serde_json::from_str::<RequestMsg>(&text) {
            Ok(parsed_message) => {
              // Grab this here as the ordering of the connections vector may change while we yield the thread!
              let num_connections = connections.len();
              let current_connection = &mut connections[index];

              // Anything that is not a keepalive counts as somebody being
              // there. Keepalives are excluded on purpose: the client sends one
              // every minute whether or not anyone is at the keyboard, so
              // counting them would mean nothing was ever idle.
              // An AI crew's orders are not somebody being there either: a
              // game left to its AI crews would otherwise play on for ever.
              if !matches!(parsed_message, RequestMsg::Ping) && !current_connection.player.is_service() {
                current_connection.last_active = Instant::now();
              }

              let previous_server = current_connection.player.server.clone();
              // They know a disguised ship by the name she shows them.
              let parsed_message = match current_connection.player.disguises() {
                Some(disguises) => disguises.see_past(parsed_message),
                None => parsed_message,
              };
              let response = self.handle_request(parsed_message, &mut current_connection.player).await;
              let server = current_connection.player.server.clone();
              // This is a bit of a hack. We use `LogoutResponse` to signal that we should close the connection.
              // but do not actually ever send it to the client (who has logged out!)
              if response.iter().filter(|msg| matches!(msg, ResponseMsg::LogoutResponse)).count() > 0 {
                // User has logged out.  Close the connection.
                event!(
                  target: LOGOUT,
                  Level::INFO,
                  email = current_connection.player.get_email().unwrap_or("UNKNOWN USER".to_string()),
                  action = format!("User intentionally logged out. Now {} connections.", num_connections - 1)
                );
                current_connection.stream.close(None).await.unwrap_or_else(|e| {
                  error!("(handle_connection) Failed to close connection as directed by logout: {e:?}");
                });
              }
              let session_key = current_connection.player.get_session_key();
              if let (Some(left), None, Some(session_key)) = (&previous_server, &server, session_key) {
                self.leave_game(left, &session_key, &mut connections).await;
              }
              self.reconcile_ai_crews(server.as_ref(), &connections);
              // Whoever left a game may have been the last person playing it.
              if previous_server.is_some() && previous_server != server {
                self.release_unattended_ai_crews(&connections);
              }
              (
                response
                  .into_iter()
                  .filter(|msg| !matches!(msg, ResponseMsg::LogoutResponse))
                  .collect(),
                // The server as it is after the message, which may have changed it
                // (e.g. with CreateScenario or JoinScenario)
                server,
              )
            }
            Err(e) => {
              error!("(handle_connection) Failed to parse message: {e:?}");
              (vec![ResponseMsg::Error(format!("Failed to parse message: {e:?}"))], None)
            }
          };
          debug!("(handle_connection) Response(s): {response:?}");

          // Send the response
          for message in response {
            let encoded_message = Encoded::new(&message);
            if is_broadcast_message(&message) {
              debug!(
                "(processor) Broadcast message {message:?} to {} connections.",
                connections.len()
              );
              for connection in &mut connections {
                // For most messages, broadcast only to those in the same server.
                // The exception is sending the Scenarios list so that everyone has that.
                if connection.player.server == incoming_server || matches!(message, ResponseMsg::Scenarios(_)) {
                  let Some(encoded) = encoded_message.for_player(&connection.player) else {
                    continue;
                  };
                  connection.stream.send(Message::Text(encoded)).await.unwrap_or_else(|e| {
                    error!("(handle_connection) Failed to send broadcast response: {e:?}");
                  });
                }
              }
            } else {
              debug!("(processor) Sending message {message:?} to connection {index}.");
              let Some(encoded) = encoded_message.for_player(&connections[index].player) else {
                continue;
              };
              connections[index]
                .stream
                .send(Message::Text(encoded))
                .await
                .unwrap_or_else(|e| {
                  error!("(handle_connection) Failed to send response: {e:?}");
                });
            }
          }
        }
        ActiveProcessorEvent::Message(Some((index, Some(Ok(Message::Close(_)))))) => {
          // Close the connection
          event!(
            target: LOGOUT,
            Level::INFO,
            email = connections[index].player.get_email().unwrap_or("(Unauthenticated users)".to_string()),
            action = format!("Connection closed ungracefully. Now {} connections.", connections.len() - 1)
          );
          if connections[index].stream.close(None).await.is_err() {
            // Expected: its socket had already closed.
            debug!("(processor) Attempted to close a connection that was already closed.  Ignoring.");
          }
          // Mark this stream for deletion
          let leaving = connections.remove(index);
          self.leave_if_service(&leaving, &mut connections).await;
          self.release_unattended_ai_crews(&connections);
          debug!("(processor) Removed connection.  Now {} connections.", connections.len());
        }
        ActiveProcessorEvent::Message(Some((index, Some(Ok(Message::Pong(_)))))) => {
          self.reclaim_place(index, &mut connections).await;
        }
        ActiveProcessorEvent::Message(Some((index, Some(res)))) => {
          error!("(processor) Unexpected message on connection {index}: {res:?}");
        }
        ActiveProcessorEvent::Message(Some((index, None))) => {
          info!("(processor) Connection {index} disconnected.  Removing.");
          let leaving = connections.remove(index);
          self.leave_if_service(&leaving, &mut connections).await;
          self.release_unattended_ai_crews(&connections);
        }
        ActiveProcessorEvent::Message(None) => {
          warn!("(processor) Strange response from message stream.  Exiting.");
          break;
        }
      }
    }
  }

  async fn handle_reload_notification(&mut self, connections: &mut Vec<Connection>, notification: ReloadNotification) {
    match notification {
      ReloadNotification::Scenarios => {
        let scenarios_message = ResponseMsg::Scenarios(self.build_scenarios_msg());
        debug!(
          "(processor) Broadcasting live scenario refresh to {} authenticated connections.",
          connections
            .iter()
            .filter(|connection| connection.player.validated_user())
            .count()
        );
        for connection in connections.iter_mut().filter(|connection| connection.player.validated_user()) {
          send_response(&mut connection.stream, &scenarios_message, "live scenario refresh").await;
          // Re-send this player's scenario failures too. The list may now be
          // empty - scenarios that failed only because the ship-template
          // registry was momentarily empty re-parse successfully - and an
          // empty list is what clears the client's banner.
          if let Some(errors_msg) = build_scenario_load_errors_refresh(&connection.player) {
            send_response(&mut connection.stream, &errors_msg, "live scenario failure refresh").await;
          }
        }
      }
      ReloadNotification::ShipTemplates => {
        debug!(
          "(processor) Broadcasting live design refresh to {} authenticated connections.",
          connections
            .iter()
            .filter(|connection| connection.player.validated_user())
            .count()
        );
        for connection in connections.iter_mut().filter(|connection| connection.player.validated_user()) {
          let design_message = ResponseMsg::DesignTemplateResponse(get_designs());
          send_response(&mut connection.stream, &design_message, "live design refresh").await;
        }
      }
      ReloadNotification::AuthorizedUsers => {
        // Pull the freshest snapshot from the shared cell. The watcher has
        // already loaded it and swapped it in by the time we get here.
        let new_dir = self
          .directory_handle
          .read()
          .expect("(handle_reload_notification) directory_handle lock poisoned")
          .clone();

        // Walk connections and force-disconnect any whose email is now in
        // the blacklist set. We collect indexes first so we can mutate the
        // vector after iteration without trying to hold a mutable borrow
        // across the await boundary.
        let mut to_disconnect: Vec<usize> = Vec::new();
        for (i, connection) in connections.iter().enumerate() {
          let Some(email) = connection.player.get_email() else {
            continue;
          };
          if new_dir.is_blacklisted(&email) {
            to_disconnect.push(i);
          }
        }

        // Iterate in reverse so removals don't shift later indexes.
        for &i in to_disconnect.iter().rev() {
          let email = connections[i].player.get_email().unwrap_or_default();
          event!(
            target: LOGOUT,
            Level::INFO,
            email = email.as_str(),
            action = "forced: blacklisted"
          );
          // Clear the session key entry then close the socket. Mirrors
          // RequestMsg::Logout.
          connections[i].player.logout(&self.session_keys);
          // An error only means its socket had already closed.
          let _ = connections[i].stream.close(None).await;
          connections.remove(i);
        }

        // The connection walk above only touches users currently online. To
        // prevent a blacklisted user from re-admitting themselves via a
        // cached cookie on the next reconnect (which `build_connection`
        // resurrects from `session_keys` alone), purge any session_keys entry
        // whose email is now in the blacklist set.
        let purged_count = {
          let mut keys = self
            .session_keys
            .lock()
            .expect("(handle_reload_notification) session_keys lock poisoned");
          let before = keys.len();
          keys.retain(|_session_key, email_opt| match email_opt {
            Some(email) => !new_dir.is_blacklisted(email),
            None => true,
          });
          before - keys.len()
        };
        if purged_count > 0 {
          event!(
            target: LOGOUT,
            Level::INFO,
            count = purged_count,
            action = "purged: blacklisted offline session_keys"
          );
        }
      }
    }
  }

  #[must_use]
  async fn build_connection(
    &mut self, email: Option<&String>, session_key: &str, stream: WebSocketStream<SubStream>,
    connections: &[Connection],
  ) -> Option<Connection> {
    let mut authenticator = clone_box(self.auth_template.as_ref());
    authenticator.set_session_key(session_key);
    authenticator.set_email(email);

    let stream = Link::new(stream);
    let mut connection = Connection {
      player: PlayerManager::new(None, authenticator),
      stream,
      last_active: Instant::now(),
    };

    // If we got a successful Some(email) then we need to fake like this was a log in by
    // letting the client know auth was successful, but also setting this player up with the old player state
    // and by sending any initialization messages.
    // We use [build_successful_auth_msgs] to keep this list of messages the same as if it was in response
    // to a login message.  In the case though of having been previously logged in and part of a scenario we need to
    // include the scenario state in the Auth message AND send an Entities message.
    if let Some(email) = email {
      // Security: cookie-based session resume MUST NOT bypass the blacklist.
      // Login and Register both consult the directory; this code path resurrects
      // the email from the in-process `session_keys` map alone, so we have to
      // re-check before issuing a fresh AuthResponse. If the user is now
      // blacklisted, drop their session_key entry and degrade to the
      // unauthenticated path so a subsequent Login is required (which will then
      // be rejected by the directory-aware authenticate_user).
      let is_blacklisted = self
        .directory_handle
        .read()
        .expect("(build_connection) directory_handle lock poisoned")
        .is_blacklisted(email);
      if is_blacklisted {
        event!(
          target: LOGOUT,
          Level::INFO,
          email = email.as_str(),
          action = "rejected: blacklisted on session resume"
        );
        connection.player.logout(&self.session_keys);
        return Some(connection);
      }

      let connected = connections
        .iter()
        .filter(|c| c.player.get_session_key().as_deref() == Some(session_key))
        .filter_map(|c| c.player.server.as_deref().map(Server::get_id))
        .collect();
      if let Some((old_server, seat)) = self.games.find_scenario_info_by_session_key(session_key, &connected) {
        let old_email = &seat.email;
        if old_email != email {
          error!("(build_connection) Found a session key for {old_email} but got a login for {email}.  This should not happen.  Ignoring.");
          return None;
        }
        connection.player.set_server(Arc::clone(old_server));
        connection.player.set_role_ship(seat.roles.clone(), seat.ship.clone());
      }

      let (role, ship) = connection.player.get_roles();

      let mut msgs = self.build_successful_auth_msgs(
        &connection.player,
        AuthResponse {
          email: email.clone(),
          scenario: connection.player.server.as_ref().map(|s| s.id.clone()),
          roles: Some(role),
          ship,
          ai_allowed: false,
        },
      );

      // Now add messages just as if we had joined this scenario.
      msgs.append(&mut self.build_post_join_msgs(&connection.player));

      let mut okay = true;
      for msg in msgs {
        let Some(encoded_message) = Encoded::new(&msg).for_player(&connection.player) else {
          continue;
        };
        if connection.stream.send(Message::Text(encoded_message)).await.is_err() {
          okay = false;
          break;
        }
      }
      if okay {
        Some(connection)
      } else {
        warn!("(processor) Failed to send AuthResponse to new connection. Assuming its bad and dropping it.");
        None
      }
    } else {
      // Unauthenticated connection - just accept it
      Some(connection)
    }
  }

  /// Resolve the round and tell the table what happened.
  ///
  /// Whoever pressed Next Round -- or, with no referee, whoever was last to say
  /// Ready -- runs it; every ready flag is cleared for the round that follows.
  /// If the round can't be played, the flags stay set and the player gets an
  /// error.
  ///
  /// # Arguments
  /// * `player` - Whoever set the round off; their game is the one played.
  /// * `server_id` - The game's id, for its ready flags and its list of
  ///   players. `None` leaves both alone.
  ///
  /// # Returns
  /// The messages for the table: the round's results and the new world, or one
  /// error.
  fn advance_round(&mut self, player: &PlayerManager, server_id: Option<&str>) -> Vec<ResponseMsg> {
    let (effects, summary) = match player.server().and_then(Server::play_round) {
      Ok(results) => results,
      Err(e) => return error_msg(e),
    };
    if let Some(server_id) = server_id {
      self.games.clear_ready(server_id);
    }
    match player.server().and_then(Server::clone_entities) {
      Ok(entities) => {
        // The entities have moved on to the next round; the results are
        // the one before it.
        let resolved = EffectsMsg {
          round: entities.round.saturating_sub(1),
          effects,
          summary,
        };
        if let Some(log) = player.server.as_ref().and_then(|server| server.log()) {
          log.round(resolved.round, &resolved.effects, &entities);
        }
        let mut msgs = vec![
          ResponseMsg::Effects(resolved),
          ResponseMsg::EntityResponse(Box::new(entities)),
        ];
        if let Some(server_id) = server_id {
          msgs.push(ResponseMsg::Users(self.games.get_user_context(server_id)));
        }
        msgs
      }
      Err(e) => entity_clone_failure_response(&e),
    }
  }

  /// Handles one request from a player and records it in the game's log.
  ///
  /// It knows nothing about sockets: [`Self::processor`] reads the request and
  /// sends the answers. The work is done by [`Self::dispatch_request`], and
  /// mostly by [`PlayerManager`], [`Server`] and [`Entities`], so that it can be
  /// tested without a connection.
  ///
  /// # Arguments
  /// * `message` - The request as it arrived.
  /// * `player` - Whoever sent it. A login or logout, joining or leaving a game, and
  ///   taking a role all change it. Until they have logged in, the only answer
  ///   to anything but a login is `PleaseLogin`.
  ///
  /// # Returns
  /// The messages to send in answer, in order. Some go to this player alone
  /// and some to everyone in the game; the caller decides which.
  ///
  /// # Panics
  /// On a `Quit` request in test mode, which is how the integration tests stop
  /// the server. Also if the session-key or user-directory lock is poisoned.
  pub async fn handle_request(&mut self, message: RequestMsg, player: &mut PlayerManager) -> Vec<ResponseMsg> {
    // An order, noted before it is handled (handling consumes it) and
    // recorded after, with whether it was taken.
    let order = crate::game_log::ships_ordered(&message).and_then(|ships| {
      let server = player.server.as_ref()?;
      server.log()?;
      let round = server.world().map_or(0, |world| world.round);
      Some((ships, round, serde_json::to_value(&message).unwrap_or_default()))
    });
    let reset = matches!(message, RequestMsg::Reset);
    let responses = self.dispatch_request(message, player).await;
    if let Some(log) = player.server.as_ref().and_then(|server| server.log()) {
      if let Some((ships, round, request)) = order {
        let accepted = !responses.iter().any(|response| matches!(response, ResponseMsg::Error(_)));
        log.order(round, &ships, player.giver(), accepted, &request);
      }
      if reset {
        if let Ok(world) = player.server().and_then(Server::clone_entities) {
          log.reset(&world);
        }
      }
    }
    responses
  }

  #[allow(clippy::too_many_lines)]
  async fn dispatch_request(&mut self, message: RequestMsg, player: &mut PlayerManager) -> Vec<ResponseMsg> {
    event!(Level::INFO, request = Into::<&str>::into(&message), contents = ?message);

    // If the connection has not logged in yet, that is the priority.
    // Nothing else is processed until login is complete. Register also
    // bypasses the gate so a fresh user can self-onboard.
    if !player.validated_user()
      && !matches!(message, RequestMsg::Login(_))
      && !matches!(message, RequestMsg::ServiceLogin(_))
      && !matches!(message, RequestMsg::Register(_))
      && !matches!(message, RequestMsg::Quit)
      && !matches!(message, RequestMsg::ValidateSession)
    {
      return vec![ResponseMsg::PleaseLogin];
    }

    // The handlers of these requests rely on the player having a game.
    if message.needs_game() && player.server.is_none() {
      let request: &str = (&message).into();
      warn!("(handle_request) Refused {request} from a player who is not in a game.");
      return error_msg("Join a scenario first.".to_string());
    }

    match message {
      RequestMsg::Login(login_msg) => {
        // But we put all this business logic into [PlayerManager.login](PlayerManager::login) rather than
        // split it up between the two locations.
        // Our role here is just to repackage the response and put it on the wire.
        player
          .login(login_msg, &self.session_keys)
          .await
          .map_or_else(error_msg, |auth_response| {
            // Now that we are successfully logged in, we can send back the design templates, entities, and users - no need to wait to be asked.
            self.build_successful_auth_msgs(player, auth_response)
          })
      }
      RequestMsg::ServiceLogin(login) => {
        let directory = self
          .directory_handle
          .read()
          .expect("(handle_request) directory lock poisoned")
          .clone();
        match self.service_auth.verify(&login.token, &directory) {
          Ok(identity) => {
            event!(target: LOG_AUTH_RESULT, Level::INFO, email = identity.as_str(), result = "Service");
            let auth_response = player.service_login(&identity, &self.session_keys);
            self.build_successful_auth_msgs(player, auth_response)
          }
          Err(e) => {
            // The detail is for the log; the wire gets one pinned tag.
            warn!("(handle_request) Service login refused: {e}");
            event!(target: LOG_AUTH_RESULT, Level::INFO, result = "ServiceRefused");
            error_msg("SERVICE_AUTH_FAILED".to_string())
          }
        }
      }
      RequestMsg::Register(register_msg) => player
        .register(register_msg, &self.session_keys)
        .await
        .map_or_else(error_msg, |auth_response| {
          self.build_successful_auth_msgs(player, auth_response)
        }),

      RequestMsg::Reset => {
        if !player.may_reset() {
          warn!("(handle_request) Ignoring a reset request from a player who is not the GM.");
          return error_msg("Not GM. Cannot reset server!".to_string());
        }
        response_with_update(player, player.server().and_then(Server::reset))
      }
      RequestMsg::AddShip(ship) => {
        if ship.controller == Some(Controller::Ai) && !self.ai_crews_shown(player) {
          return vec![ResponseMsg::Error(
            "AI crews are not available in this game.".to_string(),
          )];
        }
        response_with_update(player, player.server().and_then(|server| server.add_ship(ship)))
      }
      RequestMsg::SetPilotActions(request) => change_world(player, |world| world.set_pilot_actions(&request)),
      RequestMsg::SetShipEmissions(request) => change_world(player, |world| world.set_ship_emissions(&request)),
      RequestMsg::SetSoftwareRunning(request) => change_world(player, |world| world.set_software_running(&request)),
      RequestMsg::SetShipTeam(request) => change_world(player, |world| world.set_ship_team(&request)),
      RequestMsg::SetDisguise(request) => {
        response_with_update(player, player.server().and_then(|server| server.set_disguise(&request)))
      }
      RequestMsg::SetSquadron(request) => {
        change_world(player, |world| world.set_squadron(&request.ships, request.squadron.as_deref()))
      }
      RequestMsg::RenameSquadron(request) => {
        change_world(player, |world| world.rename_squadron(request.team, &request.from, &request.to))
      }
      RequestMsg::SetShipController(request) => {
        if request.controller == Controller::Ai && !self.ai_crews_shown(player) {
          return vec![ResponseMsg::Error(
            "AI crews are not available in this game.".to_string(),
          )];
        }
        change_world(player, |world| world.set_ship_controller(&request))
      }
      RequestMsg::SetOrders(request) => change_world(player, |world| {
        world.set_orders(&request.ship_name, request.scope, request.orders.as_deref())
      }),
      RequestMsg::SetAiReport(request) => change_world(player, |world| world.set_ai_report(&request)),
      RequestMsg::AddPlanet(planet) => change_world(player, |world| world.place_planet(planet)),
      RequestMsg::Remove(name) => change_world(player, |world| world.remove(&name)),
      RequestMsg::RenameEntity(msg) => change_world(player, |world| world.rename(&msg.current, &msg.new_name)),
      RequestMsg::SetPlan(plan) => change_world(player, |world| world.set_plan(&plan)),
      RequestMsg::SetRole(role) => {
        if player.get_email().is_none() {
          error!("(handle_request) Attempt to set role without being logged in.  Ignoring.");
          vec![ResponseMsg::Error(
            "Attempt to set role without being logged in.  Ignoring.".to_string(),
          )]
        } else {
          let mut msgs = simple_response(Ok(player.set_role(&role)));
          msgs.append(&mut player.server.as_ref().map_or_else(
            || error_msg("Cannot set role when no server has yet been joined.".to_string()),
            |server| {
              let Some(session_key) = player.get_session_key() else {
                error!("(handle_request) Attempt to set role without a session key.  Ignoring.");
                return error_msg("Cannot set role without a session key.".to_string());
              };
              self.games.update(
                server.get_id(),
                &session_key,
                &player.get_email().unwrap(),
                role.roles.clone(),
                role.ship,
              );
              self.games.set_ships(server.get_id(), &session_key, role.ships);
              // Which disguises a player sees through depends on what they crew.
              let world = match server.world() {
                Ok(world) if world.has_disguises() => world.deep_copy().ok(),
                Ok(_) | Err(_) => None,
              };
              world
                .map(|world| ResponseMsg::EntityResponse(Box::new(world)))
                .into_iter()
                .chain([ResponseMsg::Users(self.games.get_user_context(server.get_id()))])
                .collect()
            },
          ));
          msgs
        }
      }
      RequestMsg::ModifyActions(ship_actions) => change_world(player, |world| world.merge_actions(ship_actions)),
      RequestMsg::ReleaseReserve(name) => match self.refereeing_check(player, "release a ship from reserve") {
        Some(refused) => refused,
        None => change_world(player, |world| world.release_reserve(&name)),
      },
      RequestMsg::SetOpeningView(view) => match self.refereeing_check(player, "set the opening view") {
        Some(refused) => refused,
        None => change_world(player, |world| Ok(world.set_opening_view(view))),
      },
      RequestMsg::CaptainAction(msg) => {
        let result = match player.server().and_then(|server| server.captain_action(&msg)) {
          Ok(result) => result,
          Err(e) => return error_msg(e),
        };
        match player.server().and_then(Server::clone_entities) {
          Ok(entities) => vec![
            ResponseMsg::CaptainActionResult(result),
            ResponseMsg::EntityResponse(Box::new(entities)),
          ],
          Err(e) => entity_clone_failure_response(&e),
        }
      }
      RequestMsg::SetReady(ready) => {
        let Some((server_id, session_key)) = player.server_and_session() else {
          error!("(handle_request) Attempt to set ready outside a scenario.  Ignoring.");
          return error_msg("Cannot say you are ready before joining a scenario.".to_string());
        };
        if !self.games.set_ready(&server_id, &session_key, ready) {
          return error_msg("Cannot say you are ready: you are not in this scenario.".to_string());
        }
        // With nobody refereeing, the last player to say Ready presses Next
        // Round for the table -- what a referee would do on seeing the list
        // fill. An AI crew is one more player saying Ready; nobody waits on it
        // specially, and nobody can run the round out from under it.
        if ready && self.games.everyone_ready(&server_id) {
          info!("(handle_request) Everyone in {server_id} is ready; advancing the round.");
          self.advance_round(player, Some(&server_id))
        } else {
          vec![ResponseMsg::Users(self.games.get_user_context(&server_id))]
        }
      }
      RequestMsg::HoldRounds(holding) => {
        let Some((server_id, session_key)) = player.server_and_session() else {
          return error_msg("Cannot hold the rounds before joining a scenario.".to_string());
        };
        if !self.games.set_holding(&server_id, &session_key, holding) {
          return error_msg("Cannot hold the rounds: you are not in this scenario.".to_string());
        }
        // Let go with everyone already Ready: the round they were waiting on.
        if !holding && self.games.everyone_ready(&server_id) {
          self.advance_round(player, Some(&server_id))
        } else {
          vec![ResponseMsg::SimpleMsg(format!(
            "Rounds {}.",
            if holding { "held" } else { "released" }
          ))]
        }
      }
      RequestMsg::Update => {
        // The referee advances the round. Everyone else says Ready and waits:
        // two players pressing it would end the round before the rest of the
        // table had finished giving orders. A scenario with nobody refereeing
        // -- one player, or a group who all took ships -- has no such problem,
        // so anyone may advance it.
        let (own_roles, _) = player.get_roles();
        // The ship decides, not the role: a referee who takes a single station
        // to simplify their screen still runs the round.
        let refereeing = crate::payloads::is_referee(&own_roles, player.holds_ships());
        let server_id = player.server.as_ref().map(|server| server.get_id().to_string());
        if !refereeing && server_id.as_ref().is_some_and(|id| self.games.has_referee(id)) {
          return error_msg("Only the GM can advance the round.".to_string());
        }

        self.advance_round(player, server_id.as_deref())
      }
      RequestMsg::PlotCourse(order) => player
        .entities()
        .and_then(|world| helm::plot(&world, &order))
        .map_or_else(error_msg, |course| vec![ResponseMsg::Course(Box::new(course))]),
      RequestMsg::Exit => {
        info!("Received and processing Exit request.");
        // Their place in the game is given up by `leave_game`, once this returns: it
        // has to ask the player's other connections.
        let Some(server) = player.server.take() else {
          error!("(handle_request) Attempt to exit scenario  without being in a scenario.  Ignoring.");
          return vec![ResponseMsg::Error(
            "Attempt to logout without being in a scenario.  Ignoring.".to_string(),
          )];
        };
        event!(
          target: LOG_SCENARIO_ACTIVITY,
          Level::INFO,
          email = player.get_email().unwrap_or_default(),
          scenario = server.get_id(),
          action = "exit"
        );
        player.set_role_ship(vec![crate::payloads::Role::General], None);

        vec![ResponseMsg::SimpleMsg("Left the scenario.".to_string())]
      }
      RequestMsg::Logout => {
        info!("Received and processing logout request.");
        player.logout(&self.session_keys);

        vec![ResponseMsg::LogoutResponse]
      }
      RequestMsg::ValidateSession => {
        // Check if the current session is valid by looking up the session key
        if let Some(session_key) = player.get_session_key() {
          let session_keys_lock = self.session_keys.lock().unwrap();
          if let Some(Some(email)) = session_keys_lock.get(&session_key) {
            // Session is valid and user is logged in
            debug!("(ValidateSession) Session key is valid, user email: {}", email);
            let email_clone = email.clone();
            drop(session_keys_lock);
            // Security: blacklisted users must not be re-admitted via a cached
            // session cookie. Drop the session_keys entry and require a fresh
            // login (which will then be rejected by the directory-aware
            // authenticate_user).
            let is_blacklisted = self
              .directory_handle
              .read()
              .expect("(ValidateSession) directory_handle lock poisoned")
              .is_blacklisted(&email_clone);
            if is_blacklisted {
              event!(
                target: LOGOUT,
                Level::INFO,
                email = email_clone.as_str(),
                action = "rejected: blacklisted on validate-session"
              );
              player.logout(&self.session_keys);
              return vec![ResponseMsg::PleaseLogin];
            }
            let (role, ship) = player.get_roles();
            let ai_allowed = self.may_use_ai(&email_clone);
            vec![ResponseMsg::AuthResponse(AuthResponse {
              email: email_clone,
              scenario: player.server.as_ref().map(|s| s.id.clone()),
              roles: Some(role),
              ship,
              ai_allowed,
            })]
          } else {
            // Session key exists but no email (not logged in yet)
            debug!("(ValidateSession) Session key exists but no email found in map");
            drop(session_keys_lock);
            vec![ResponseMsg::PleaseLogin]
          }
        } else {
          // No session key found
          debug!("(ValidateSession) No session key found on player");
          vec![ResponseMsg::PleaseLogin]
        }
      }
      RequestMsg::JoinScenario(join_scenario) => {
        if let Some(server) = self.games.get(&join_scenario.scenario_name).map(Arc::clone) {
          player.set_server(Arc::clone(&server));
          event!(
            target: LOG_SCENARIO_ACTIVITY,
            Level::INFO,
            email = player.get_email().unwrap(),
            scenario = join_scenario.scenario_name,
            action = "join"
          );
          let Some(session_key) = player.get_session_key() else {
            error!("(handle_request) Attempt to join scenario without a session key.  Ignoring.");
            return vec![ResponseMsg::Error(
              "Attempt to join scenario without a session key.  Ignoring.".to_string(),
            )];
          };
          self.games.update(
            server.get_id(),
            &session_key,
            &player.get_email().unwrap(),
            player.get_roles().0,
            player.get_roles().1,
          );
          let mut msgs = vec![ResponseMsg::JoinedScenario(join_scenario.scenario_name)];
          msgs.append(&mut self.build_post_join_msgs(player));
          msgs
        } else {
          vec![ResponseMsg::Error("Scenario does not exist.".to_string())]
        }
      }
      RequestMsg::CreateScenario(create_scenario) => {
        debug!("(Processor.handle_request) Creating scenario {}", create_scenario.name);
        if self.games.get(&create_scenario.name).is_some() {
          return vec![ResponseMsg::Error("Scenario name already exists.".to_string())];
        }

        let scenario_full_name = if create_scenario.scenario.is_empty() {
          String::new()
        } else {
          format!("{}/{}", self.scenario_dir, create_scenario.scenario)
        };
        debug!(
          "(Processor.handle_request) Creating scenario {} from {scenario_full_name}",
          create_scenario.name
        );
        // Every game offers AI crews, if this server has an AI service to
        // crew them. The ships chosen for them on the new-game screen get
        // them; without a choice the file's stands. Without a service every
        // ship is crewed by people, whatever was asked -- except in the
        // scenario builder, where nothing plays and an AI marking is part of
        // the file being edited, which saving must not strip.
        let builder = is_scenario_builder(&create_scenario.name);
        let ai = self.ai_service.is_some() || builder;
        let dice = if self.test_mode { Dice::Fixed } else { Dice::Random };
        let mut server = Server::new(&create_scenario.name, &scenario_full_name)
          .await
          .with_ai(ai)
          .with_dice(dice);
        if let (true, Some(ai_ships)) = (ai, &create_scenario.ai_ships) {
          server = server.with_ai_ships(ai_ships);
        }
        // Create the new server, add it to the table of games, and put the player in it.
        let server = Arc::new(server);
        // Every game is recorded; a scenario being built is not a game.
        if let Some(dir) = &self.game_log_dir {
          if !is_scenario_builder(&create_scenario.name) {
            server.start_log(dir, &create_scenario.scenario);
          }
        }
        self.games.insert(Arc::clone(&server), &create_scenario.scenario);
        event!(
          target: LOG_SCENARIO_ACTIVITY,
          Level::INFO,
          email = player.get_email().unwrap(),
          scenario = create_scenario.name,
          action = "create"
        );
        let Some(session_key) = player.get_session_key() else {
          error!("(handle_request) Attempt to create scenario without a session key.  Ignoring.");
          return vec![ResponseMsg::Error(
            "Attempt to create scenario without a session key.  Ignoring.".to_string(),
          )];
        };
        self.games.update(
          server.get_id(),
          &session_key,
          &player.get_email().unwrap(),
          player.get_roles().0,
          player.get_roles().1,
        );
        event!(
          target: LOG_SCENARIO_ACTIVITY,
          Level::INFO,
          email = player.get_email().unwrap(),
          scenario = create_scenario.name,
          action = "join"
        );
        player.set_server(server);

        let mut msgs = vec![
          ResponseMsg::JoinedScenario(create_scenario.name),
          ResponseMsg::Scenarios(self.build_scenarios_msg()),
        ];
        msgs.append(&mut self.build_post_join_msgs(player));
        msgs
      }
      RequestMsg::SaveScenario(save_msg) => self.handle_save_scenario(player, save_msg).await,
      RequestMsg::Quit => {
        if !self.test_mode {
          warn!("Receiving a quit request in non-test mode.  Ignoring.");
          return vec![];
        }
        info!("Received and processing quit request.");
        panic!("Time to exit");
      }
      RequestMsg::EntitiesRequest => {
        info!("Received and processing get request.");
        match player.server().and_then(Server::clone_entities) {
          Ok(entities) => vec![ResponseMsg::EntityResponse(Box::new(entities))],
          Err(e) => entity_clone_failure_response(&e),
        }
      }
      RequestMsg::DesignTemplateRequest => {
        info!("Received and processing get designs request.");
        vec![ResponseMsg::DesignTemplateResponse(get_designs())]
      }
      RequestMsg::Ping => vec![ResponseMsg::Pong],
    }
  }

  /// Build the list of messages to send back to the client after a successful login.
  /// This is used both when a user logs in and when a user reconnects.
  ///
  /// # Arguments
  /// * `auth_response` - The authentication response from the server.
  /// * `server` - The server object.
  /// * `session_keys` - The session keys for all connections.  This is a map of session keys to email addresses.  Used here when a user logs in (to update this info)
  ///
  /// # Returns
  /// A vector of messages to send back to the client.
  ///
  /// # Panics
  /// If the session keys cannot be locked.
  #[allow(clippy::implicit_hasher)]
  #[must_use]
  pub fn build_successful_auth_msgs(
    &self, player: &PlayerManager, mut auth_response: AuthResponse,
  ) -> Vec<ResponseMsg> {
    auth_response.ai_allowed = self.may_use_ai(&auth_response.email);
    let mut msgs = vec![
      ResponseMsg::AuthResponse(auth_response),
      ResponseMsg::Scenarios(self.build_scenarios_msg()),
      ResponseMsg::DesignTemplateResponse(get_designs()),
    ];
    if let Some(errors_msg) = build_scenario_load_errors_for_player(player) {
      msgs.push(errors_msg);
    }
    msgs
  }

  /// Build the list of scenarios and scenario templates to send back to the client.
  ///
  /// # Panics
  /// Panics if the scenarios list hasn't been initialized.
  #[must_use]
  pub fn build_scenarios_msg(&self) -> ScenariosMsg {
    ScenariosMsg {
      current_scenarios: self.games.current_scenario_list(),
      templates: get_scenarios_snapshot().as_ref().clone(),
      ai_crews: self.ai_service.is_some(),
    }
  }

  /// Build the list of messages to send back to the client after a successful join of a scenario.
  ///
  /// # Arguments
  /// * `player` - The player who has just joined.
  ///
  /// # Returns
  /// Whether AI crews can be used, the world, and who else is playing. An error
  /// takes the world's place if it can't be read. Empty if the player is not in
  /// a game.
  #[must_use]
  pub fn build_post_join_msgs(&self, player: &PlayerManager) -> Vec<ResponseMsg> {
    let Some(server) = &player.server else {
      return vec![];
    };
    let mut msgs = vec![ResponseMsg::AiCrews(self.ai_crews_shown(player))];
    match player.server().and_then(Server::clone_entities) {
      Ok(entities) => msgs.push(ResponseMsg::EntityResponse(Box::new(entities))),
      Err(e) => msgs.append(&mut entity_clone_failure_response(&e)),
    }
    msgs.push(ResponseMsg::Users(self.games.get_user_context(server.get_id())));
    msgs
  }

  /// Persist the player's currently-loaded scenario to the configured scenario
  /// directory (local FS or `gs://...`). Performs name sanitization, ownership
  /// enforcement, and force-overwrite handshake. On success, refreshes the
  /// global scenarios snapshot and broadcasts an updated `Scenarios` message.
  async fn handle_save_scenario(&self, player: &PlayerManager, save_msg: SaveScenarioMsg) -> Vec<ResponseMsg> {
    let Some(user_email) = player.get_email() else {
      return vec![ResponseMsg::Error(
        "Must be authenticated to save a scenario.".to_string(),
      )];
    };
    let Some(server) = player.server.clone() else {
      return vec![ResponseMsg::Error("Not in a scenario; nothing to save.".to_string())];
    };

    // Sanitize the requested name. Reject anything that could escape the scenario
    // directory or hit a hidden/reserved file. Auto-append `.json` when missing
    // so the picker (which loads `*.json`) sees the new entry.
    let raw = save_msg.name.trim();
    if raw.is_empty() {
      return vec![ResponseMsg::Error("Scenario name cannot be empty.".to_string())];
    }
    if raw.contains('/') || raw.contains('\\') || raw.contains("..") || raw.starts_with('.') {
      return vec![ResponseMsg::Error("Invalid scenario name.".to_string())];
    }
    let has_json_ext = std::path::Path::new(raw)
      .extension()
      .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    let file_name = if has_json_ext {
      raw.to_string()
    } else {
      format!("{raw}.json")
    };
    let file_stem = file_name.trim_end_matches(".json").to_string();
    let full_path = format!("{}/{}", self.scenario_dir, file_name);
    let practice = is_tutorial_builder(server.get_id());

    // A practice save never reaches the file, so whose it is does not matter.
    if !practice {
      if let Some(refusal) = refuse_to_overwrite(&full_path, &user_email, save_msg.force_overwrite).await {
        return vec![refusal];
      }
    }

    // Stamp metadata + filename onto the live Entities, then snapshot to JSON.
    // The dialog's "Display Name" is what lands in metadata.name; the on-disk
    // filename is tracked separately on Entities.filename. If the user didn't
    // provide a display name, fall back to the file stem so metadata.name
    // is never blank (the picker renders it).
    let display_label = if save_msg.display_name.trim().is_empty() {
      file_stem.clone()
    } else {
      save_msg.display_name.clone()
    };
    let json = {
      let mut entities = match server.world() {
        Ok(e) => e,
        Err(e) => return error_msg(e),
      };
      entities.metadata = MetaData {
        name: display_label.clone(),
        description: save_msg.description.clone(),
        owner: user_email.clone(),
        // The save dialog does not edit the round limit, so it goes back out
        // as it came in. Leaving it to the default dropped it on every save.
        rounds: entities.metadata.rounds,
        escape_needed: entities.metadata.escape_needed,
        ..MetaData::default()
      };
      entities.filename.clone_from(&file_name);
      match entities.to_scenario_file_json() {
        Ok(bytes) => bytes,
        Err(e) => return vec![ResponseMsg::Error(format!("Failed to serialize scenario: {e}"))],
      }
    };

    if practice {
      event!(
        target: LOG_SCENARIO_ACTIVITY,
        Level::INFO,
        email = user_email.as_str(),
        scenario = file_name.as_str(),
        action = "tutorial save, not written"
      );
      // Everything a save checks has been checked; nothing is written, and no
      // scenario list changes.
      return vec![ResponseMsg::ScenarioSaved(file_name)];
    }

    if let Err(e) = write_local_or_cloud_file(&full_path, json).await {
      return vec![ResponseMsg::Error(format!("Failed to write scenario: {e}"))];
    }

    event!(
      target: LOG_FILE_USE,
      Level::INFO,
      file_name = full_path.as_str(),
      use = "Save scenario."
    );
    event!(
      target: LOG_SCENARIO_ACTIVITY,
      Level::INFO,
      email = user_email.as_str(),
      scenario = file_name.as_str(),
      action = "save"
    );

    // Refresh the global scenarios snapshot so the picker reflects this save
    // immediately, instead of waiting for the 5s file-watcher poll.
    let new_metadata = server.world().map(|e| e.metadata.clone()).ok();
    if let Some(metadata) = new_metadata {
      let mut scenarios: Vec<(String, MetaData)> = (*get_scenarios_snapshot()).clone();
      if let Some(idx) = scenarios.iter().position(|(n, _)| n == &file_name) {
        scenarios[idx] = (file_name.clone(), metadata);
      } else {
        scenarios.push((file_name.clone(), metadata));
      }
      replace_scenarios(scenarios);
    }

    vec![
      ResponseMsg::ScenarioSaved(file_name),
      ResponseMsg::Scenarios(self.build_scenarios_msg()),
    ]
  }
}

// Utility functions to help build messages etc.

/// Whether everyone in the scenario should see this, rather than only the
/// player whose request produced it.
///
/// Effects are the round's results and the explosions and beams that go with
/// them: they describe what happened to the whole board, so sending them only
/// to whoever pressed Next Round left every other player with an empty log and
/// a silent screen.
fn is_broadcast_message(message: &ResponseMsg) -> bool {
  matches!(
    message,
    ResponseMsg::EntityResponse(_) | ResponseMsg::Users(_) | ResponseMsg::Scenarios(_) | ResponseMsg::Effects(_)
  )
}

/// The world in `message` with the ships held in reserve taken out, for a
/// player who is not the referee; `None` if it is not the world or holds no
/// reserves, which is nearly always, so only then is anything re-encoded.
fn without_reserves(message: &ResponseMsg) -> Option<Utf8Bytes> {
  let ResponseMsg::EntityResponse(entities) = message else {
    return None;
  };
  if entities.reserves.is_empty() {
    return None;
  }
  let mut value = serde_json::to_value(message).ok()?;
  value
    .get_mut("EntityResponse")
    .and_then(serde_json::Value::as_object_mut)?
    .remove("reserves");
  serde_json::to_string(&value).ok().map(Into::into)
}

/// A message to send to several players, each of whom may see it differently.
struct Encoded<'a> {
  message: &'a ResponseMsg,
  /// The message as it is.
  whole: Utf8Bytes,
  /// The world without its reserves, for everyone but the referee.
  stripped: Option<Utf8Bytes>,
}

impl<'a> Encoded<'a> {
  /// Encodes a message.
  ///
  /// # Arguments
  /// * `message` - The message.
  ///
  /// # Returns
  /// The message, ready to be sent to any player.
  fn new(message: &'a ResponseMsg) -> Self {
    // Our own message types always encode: they have no maps with keys that
    // aren't text.
    #[allow(clippy::expect_used)]
    let whole = serde_json::to_string(message)
      .expect("(Encoded.new) Failed to serialize response")
      .into();
    Encoded {
      message,
      whole,
      stripped: without_reserves(message),
    }
  }

  /// The message as one player may see it: only the referee sees the ships in
  /// reserve, and ships of other sides wear their disguises.
  ///
  /// # Arguments
  /// * `player` - Who it goes to.
  ///
  /// # Returns
  /// The message, or `None` if it must not be sent. An AI crew that has not
  /// taken its ships yet is not sent a world with disguises in it: it would
  /// not know its own ships. It is sent the world as it takes them.
  fn for_player(&self, player: &PlayerManager) -> Option<Utf8Bytes> {
    let Some(disguises) = player.disguises() else {
      let shown = self.stripped.as_ref().filter(|_| !sees_reserves(player));
      return Some(shown.unwrap_or(&self.whole).clone());
    };
    if player.is_service() && !player.holds_ships() && matches!(self.message, ResponseMsg::EntityResponse(_)) {
      return None;
    }
    match disguises.put_on(self.message) {
      Ok(Some(disguised)) => serde_json::to_string(&disguised).ok().map(Into::into),
      Ok(None) => Some(self.whole.clone()),
      Err(e) => {
        error!("(Encoded.for_player) Could not disguise a message: {e:?}");
        None
      }
    }
  }
}

/// Whether this player is shown the ships held in reserve: the referee, and
/// nobody else. Not the AI service, which plays sides and must not know what
/// is coming.
fn sees_reserves(player: &PlayerManager) -> bool {
  !player.is_service() && crate::payloads::is_referee(&player.get_roles().0, player.holds_ships())
}

#[allow(clippy::unnecessary_wraps)]
fn error_msg(err_msg: String) -> Vec<ResponseMsg> {
  vec![ResponseMsg::Error(err_msg)]
}

/// Makes a change that a player asks for to the world of their game.
///
/// # Arguments
/// * `player` - Whoever asked.
/// * `change` - Makes the change, and gives a message for the player.
///
/// # Returns
/// The message and the changed world, or one error.
fn change_world(
  player: &PlayerManager, change: impl FnOnce(&mut Entities) -> Result<String, String>,
) -> Vec<ResponseMsg> {
  response_with_update(player, player.entities().and_then(|mut world| change(&mut world)))
}

fn response_with_update(player: &PlayerManager, result: Result<String, String>) -> Vec<ResponseMsg> {
  result.map_or_else(error_msg, |msg| match player.server().and_then(Server::clone_entities) {
    Ok(entities) => vec![
      ResponseMsg::SimpleMsg(msg),
      ResponseMsg::EntityResponse(Box::new(entities)),
    ],
    Err(e) => entity_clone_failure_response(&e),
  })
}

/// Build the Error response we send when `clone_entities` returns Err.
/// Logging here gives us a single chokepoint for diagnosing the inconsistent
/// state that triggered it (typically a planet/missile reference that points
/// at a removed entity — `Entities::remove` should reject those).
fn entity_clone_failure_response(err: &str) -> Vec<ResponseMsg> {
  error!(target: "callisto::processor", "(processor) clone_entities failed: {err}");
  vec![ResponseMsg::Error(format!("Internal entity state inconsistent: {err}"))]
}

fn simple_response(result: Result<String, String>) -> Vec<ResponseMsg> {
  result.map_or_else(error_msg, |msg| vec![ResponseMsg::SimpleMsg(msg)])
}

/// Filter the scenario-failure registry to entries the given player owns and
/// wrap them in a `ScenarioLoadErrors` response. Returns `None` if the player
/// has no email (cannot match an owner) or no scenarios of theirs are broken.
/// Owner matching is case-insensitive to match how emails are normalized
/// elsewhere in the auth flow. See [`build_scenario_load_errors_refresh`] for
/// the variant used after a reload.
fn build_scenario_load_errors_for_player(player: &PlayerManager) -> Option<ResponseMsg> {
  let email = player.get_email()?;
  let email_lc = email.to_lowercase();
  let failures = get_scenario_failures_snapshot();
  let owned: Vec<ScenarioLoadErrorMsg> = failures
    .iter()
    .filter(|f| !f.owner.is_empty() && f.owner.to_lowercase() == email_lc)
    .map(|f| ScenarioLoadErrorMsg {
      filename: f.filename.clone(),
      error: f.error.clone(),
    })
    .collect();
  if owned.is_empty() {
    None
  } else {
    Some(ResponseMsg::ScenarioLoadErrors(owned))
  }
}

/// As [`build_scenario_load_errors_for_player`], but yields a message even when
/// the player has no broken scenarios.
///
/// This is the refresh path, used after a scenario reload. An *empty* list is
/// exactly how a connected client is told its previously-reported failures have
/// cleared: a scenario that failed only because the ship-template registry was
/// briefly empty on a cold start re-parses successfully, and without this the
/// client would keep showing a stale "scenario file(s) failed to load" banner
/// until the page was reloaded.
///
/// Login deliberately keeps the `Option` form instead - a client starts with an
/// empty banner already, so an empty message there is just noise on the wire.
fn build_scenario_load_errors_refresh(player: &PlayerManager) -> Option<ResponseMsg> {
  let email = player.get_email()?;
  let email_lc = email.to_lowercase();
  let owned: Vec<ScenarioLoadErrorMsg> = get_scenario_failures_snapshot()
    .iter()
    .filter(|f| !f.owner.is_empty() && f.owner.to_lowercase() == email_lc)
    .map(|f| ScenarioLoadErrorMsg {
      filename: f.filename.clone(),
      error: f.error.clone(),
    })
    .collect();
  Some(ResponseMsg::ScenarioLoadErrors(owned))
}

async fn send_response(stream: &mut Link, message: &ResponseMsg, context: &str) {
  let encoded_message: Utf8Bytes = serde_json::to_string(message).expect("Failed to serialize response").into();
  stream.send(Message::Text(encoded_message)).await.unwrap_or_else(|e| {
    error!("(processor) Failed to send {context}: {e:?}");
  });
}

#[cfg(test)]
mod idle_tests {
  use super::{all_connections_idle, is_broadcast_message, without_reserves, ResponseMsg, IDLE_TIMEOUT};
  use std::sync::Arc;
  use std::time::{Duration, Instant};

  #[test]
  fn nothing_to_disconnect_when_there_are_no_connections() {
    // Not "idle": there is nobody to drop, and the service scales down anyway.
    assert!(!all_connections_idle(&[], Instant::now(), IDLE_TIMEOUT));
  }

  #[test]
  fn one_active_connection_keeps_everyone_alive() {
    let now = Instant::now();
    let long_ago = now.checked_sub(IDLE_TIMEOUT + Duration::from_secs(60)).unwrap();
    // Two people wandered off, one is still playing.
    assert!(!all_connections_idle(&[long_ago, long_ago, now], now, IDLE_TIMEOUT));
  }

  #[test]
  fn all_quiet_is_idle() {
    let now = Instant::now();
    let long_ago = now.checked_sub(IDLE_TIMEOUT + Duration::from_secs(1)).unwrap();
    assert!(all_connections_idle(&[long_ago, long_ago], now, IDLE_TIMEOUT));
  }

  #[test]
  fn just_under_the_timeout_is_not_idle() {
    let now = Instant::now();
    let recent = now
      .checked_sub(IDLE_TIMEOUT.checked_sub(Duration::from_secs(1)).unwrap())
      .unwrap();
    assert!(!all_connections_idle(&[recent], now, IDLE_TIMEOUT));
  }

  /// The round's results and its explosions belong to everyone at the table,
  /// not only whoever pressed Next Round.
  #[test]
  fn effects_go_to_the_whole_scenario() {
    assert!(is_broadcast_message(&ResponseMsg::Effects(crate::payloads::EffectsMsg {
      summary: crate::payloads::RoundSummary::default(),
      round: 1,
      effects: vec![]
    })));
    assert!(!is_broadcast_message(&ResponseMsg::SimpleMsg("done".to_string())));
  }

  /// Only the referee is sent the ships held in reserve; a world with none
  /// is sent to everyone as it is, without being encoded twice.
  #[test]
  fn reserves_are_kept_from_the_players() {
    use crate::entity::{Entities, Vec3};
    use crate::ship::ShipDesignTemplate;
    let mut entities = Entities::new();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship(
      "Seen".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &design,
      None,
      None,
    );
    assert!(without_reserves(&ResponseMsg::EntityResponse(Box::new(entities.clone()))).is_none());
    entities.add_ship(
      "Hidden".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &design,
      None,
      None,
    );
    entities.hold_in_reserve("Hidden").unwrap();

    let message = ResponseMsg::EntityResponse(Box::new(entities));
    let full = serde_json::to_string(&message).unwrap();
    assert!(full.contains("Hidden"));
    let stripped = without_reserves(&message).expect("a world with reserves is stripped");
    assert!(!stripped.as_str().contains("Hidden"), "{}", stripped.as_str());
    assert!(stripped.as_str().contains("Seen"));
    assert!(without_reserves(&ResponseMsg::SimpleMsg("Hidden".to_string())).is_none());
  }

  /// A crew of another side is sent a disguised ship as she looks, and an AI
  /// crew no world at all until it has taken its ships.
  #[test_log::test(tokio::test)]
  async fn disguises_are_put_on_for_the_other_sides() {
    use super::Encoded;
    use crate::authentication::MockAuthenticator;
    use crate::entity::Vec3;
    use crate::payloads::{DisguiseChoice, Role, SetDisguise};
    use crate::player::PlayerManager;
    use crate::server::Server;
    use crate::ship::{config_test_ship_templates, get_ship_template, PowerSystem};

    config_test_ship_templates().await;
    let server = Arc::new(Server::new("test", "").await);
    {
      let mut world = server.world().unwrap();
      for (name, design) in [("Executor", "Harrier"), ("Foe", "Buccaneer")] {
        let design = get_ship_template(design).unwrap();
        let origin = Vec3::new(0.0, 0.0, 0.0);
        world.add_ship(name.to_string(), origin, origin, &design, None, None);
      }
      let executor = world.ships.get_mut("Executor").unwrap();
      executor.set_online(PowerSystem::Feature(0), true);
    }
    let request = SetDisguise {
      ship_name: "Executor".to_string(),
      disguise: Some(DisguiseChoice {
        name: "Beagle".to_string(),
        design: "Gazelle".to_string(),
      }),
    };
    server.set_disguise(&request).unwrap();

    let message = ResponseMsg::EntityResponse(Box::new(server.clone_entities().unwrap()));
    let encoded = Encoded::new(&message);
    let player = |ship: Option<&str>| {
      let mut player =
        PlayerManager::new(Some(Arc::clone(&server)), Box::new(MockAuthenticator::new("http://localhost")));
      player.set_role_ship(vec![Role::General], ship.map(str::to_string));
      player
    };
    let text = |player: &PlayerManager| encoded.for_player(player).unwrap().as_str().to_string();
    assert!(text(&player(None)).contains("Executor"), "the referee");
    assert!(text(&player(Some("Executor"))).contains("Executor"), "her crew");
    let seen = text(&player(Some("Foe")));
    assert!(seen.starts_with("{\"EntityResponse\"") && seen.contains("Beagle") && !seen.contains("Executor"));

    let mut ai = player(None);
    ai.service_login("ai", &Arc::default());
    assert!(encoded.for_player(&ai).is_none());
    ai.set_role_ship(vec![Role::General], Some("Foe".to_string()));
    assert!(text(&ai).contains("Beagle"));
    assert!(serde_json::from_str::<ResponseMsg>(&text(&ai)).is_ok());
  }

  #[test]
  fn the_timeout_is_half_an_hour() {
    // Named here so changing it is a deliberate act rather than a stray edit.
    assert_eq!(IDLE_TIMEOUT, Duration::from_mins(30));
  }
}

#[cfg(test)]
mod request_tests {
  use super::{Processor, RequestMsg};
  use crate::authentication::{Authenticator, MockAuthenticator, UserDirectory};
  use crate::payloads::ResponseMsg;
  use crate::player::PlayerManager;
  use crate::server::Server;
  use std::collections::HashMap;
  use std::sync::{Arc, Mutex, RwLock};

  /// A processor with no connections and no games.
  fn processor(test_mode: bool) -> Processor {
    let (_connections, connection_receiver) = futures::channel::mpsc::channel(1);
    let (_reloads, reload_receiver) = futures::channel::mpsc::unbounded();
    Processor::new(
      connection_receiver,
      reload_receiver,
      Box::new(MockAuthenticator::new("http://localhost")),
      Arc::new(Mutex::new(HashMap::new())),
      "scenarios",
      test_mode,
      Arc::new(RwLock::new(Arc::new(UserDirectory::default()))),
    )
  }

  /// Send `request` from a new connection, logged in as `email` if there is
  /// one, that has not joined a game.
  async fn send_before_joining(request: RequestMsg, email: Option<&str>, test_mode: bool) -> Vec<ResponseMsg> {
    let mut processor = processor(test_mode);
    let mut authenticator = MockAuthenticator::new("http://localhost");
    authenticator.set_email(email.map(str::to_string).as_ref());
    let mut player = PlayerManager::new(None, Box::new(authenticator));
    processor.handle_request(request, &mut player).await
  }

  /// One task runs every game, so a client must not be able to stop it.
  #[tokio::test]
  async fn quit_is_ignored_outside_test_mode() {
    assert!(send_before_joining(RequestMsg::Quit, None, false).await.is_empty());
  }

  #[tokio::test]
  #[should_panic(expected = "Time to exit")]
  async fn quit_stops_the_server_in_test_mode() {
    send_before_joining(RequestMsg::Quit, None, true).await;
  }

  /// Every request about a game is refused when the player isn't in one.
  #[tokio::test]
  async fn game_requests_are_refused_before_joining_a_game() {
    let requests = [
      r#"{"AddShip": {"name": "A", "position": [0, 0, 0], "velocity": [0, 0, 0], "design": "Buccaneer"}}"#,
      r##"{"AddPlanet": {"name": "A", "position": [0, 0, 0], "color": "#fff", "radius": 1, "mass": 1}}"##,
      r#"{"Remove": "A"}"#,
      r#"{"RenameEntity": {"current": "A", "new_name": "B"}}"#,
      r#"{"SetPlan": {"name": "A", "plan": []}}"#,
      r#"{"PlotCourse": {"ship": "A", "order": {"Navigate": {}}}}"#,
      r#"{"SetPilotActions": {"ship_name": "A"}}"#,
      r#"{"SetShipEmissions": {"ship_name": "A"}}"#,
      r#"{"SetSoftwareRunning": {"ship_name": "A", "software": {"kind": "Library"}, "running": true}}"#,
      r#"{"SetShipTeam": {"ship_name": "A"}}"#,
      r#"{"SetSquadron": {"ships": ["A"], "squadron": "B"}}"#,
      r#"{"RenameSquadron": {"from": "A", "to": "B"}}"#,
      r#"{"SetShipController": {"ship_name": "A", "controller": "Human"}}"#,
      r#"{"SetOrders": {"ship_name": "A"}}"#,
      r#"{"SetAiReport": {"ship_name": "A"}}"#,
      r#"{"ModifyActions": []}"#,
      r#"{"CaptainAction": {"ship_name": "A"}}"#,
      r#"{"ReleaseReserve": "A"}"#,
      r#"{"SetOpeningView": null}"#,
      r#"{"SetReady": true}"#,
      r#"{"HoldRounds": true}"#,
      r#"{"SaveScenario": {"name": "a", "display_name": "A", "description": "", "force_overwrite": false}}"#,
      r#""Update""#,
      r#""EntitiesRequest""#,
      r#""Exit""#,
      r#""Reset""#,
    ];
    for json in requests {
      let request: RequestMsg = serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"));
      let responses = send_before_joining(request, Some("player@example.com"), false).await;
      assert!(matches!(responses.as_slice(), [ResponseMsg::Error(_)]), "{json}: {responses:?}");
    }
  }

  /// A player whose game is no longer in the table of games is still answered.
  #[tokio::test]
  async fn requests_are_answered_when_the_game_is_not_in_the_table() {
    crate::ship::config_test_ship_templates().await;
    for json in [r#""Update""#, r#"{"SetRole": {"roles": ["Pilot"]}}"#] {
      let mut processor = processor(false);
      let mut authenticator = MockAuthenticator::new("http://localhost");
      authenticator.set_email(Some(&"player@example.com".to_string()));
      authenticator.set_session_key("key");
      let server = Arc::new(Server::new("game", "").await);
      let mut player = PlayerManager::new(Some(server), Box::new(authenticator));
      let request: RequestMsg = serde_json::from_str(json).unwrap();
      let responses = processor.handle_request(request, &mut player).await;
      let users = responses.iter().find_map(|response| match response {
        ResponseMsg::Users(users) => Some(users.len()),
        _ => None,
      });
      assert_eq!(users, Some(0), "{json}: {responses:?}");
    }
  }

  /// A request about a game that broke in a panic gets an error, not a panic
  /// of its own.
  #[tokio::test]
  async fn requests_about_a_broken_game_give_an_error() {
    crate::ship::config_test_ship_templates().await;
    let requests = [
      r#"{"AddShip": {"name": "A", "position": [0, 0, 0], "velocity": [0, 0, 0], "design": "Buccaneer"}}"#,
      r##"{"AddPlanet": {"name": "A", "position": [0, 0, 0], "color": "#fff", "radius": 1, "mass": 1}}"##,
      r#"{"Remove": "A"}"#,
      r#"{"SetPlan": {"name": "A", "plan": []}}"#,
      r#"{"PlotCourse": {"ship": "A", "order": {"Navigate": {}}}}"#,
      r#"{"ModifyActions": []}"#,
      r#"{"CaptainAction": {"ship_name": "A"}}"#,
      r#"{"SetOpeningView": null}"#,
      r#""Update""#,
      r#""EntitiesRequest""#,
      r#""Reset""#,
    ];
    let server = Arc::new(Server::new("game", "").await);
    let broken = Arc::clone(&server);
    let panicked = std::thread::spawn(move || {
      let _world = broken.world().unwrap();
      panic!("break the lock");
    })
    .join();
    assert!(panicked.is_err());
    for json in requests {
      let mut authenticator = MockAuthenticator::new("http://localhost");
      authenticator.set_email(Some(&"player@example.com".to_string()));
      let mut player = PlayerManager::new(Some(Arc::clone(&server)), Box::new(authenticator));
      let request: RequestMsg = serde_json::from_str(json).unwrap();
      let responses = processor(false).handle_request(request, &mut player).await;
      assert!(
        matches!(responses.as_slice(), [ResponseMsg::Error(e)] if e.contains("can't continue after an internal error")),
        "{json}: {responses:?}"
      );
    }
  }

  /// Joining a game that broke in a panic is answered with an error in place
  /// of the world.
  #[tokio::test]
  async fn joining_a_broken_game_gives_an_error() {
    crate::ship::config_test_ship_templates().await;
    let server = Arc::new(Server::new("game", "").await);
    let broken = Arc::clone(&server);
    let panicked = std::thread::spawn(move || {
      let _world = broken.world().unwrap();
      panic!("break the lock");
    })
    .join();
    assert!(panicked.is_err());

    let mut processor = processor(false);
    processor.games.insert(server, "");
    let mut authenticator = MockAuthenticator::new("http://localhost");
    authenticator.set_email(Some(&"player@example.com".to_string()));
    authenticator.set_session_key("key");
    let mut player = PlayerManager::new(None, Box::new(authenticator));
    let request: RequestMsg = serde_json::from_str(r#"{"JoinScenario": {"scenario_name": "game"}}"#).unwrap();
    let responses = processor.handle_request(request, &mut player).await;
    assert!(
      matches!(
        responses.as_slice(),
        [
          ResponseMsg::JoinedScenario(_),
          ResponseMsg::AiCrews(_),
          ResponseMsg::Error(_),
          ResponseMsg::Users(_)
        ]
      ),
      "{responses:?}"
    );
  }

  /// Taking a role outside a game is refused. It is answered in two parts, so
  /// it is not in the list above.
  #[tokio::test]
  async fn a_role_is_refused_before_joining_a_game() {
    let request: RequestMsg = serde_json::from_str(r#"{"SetRole": {"roles": ["Pilot"]}}"#).unwrap();
    let responses = send_before_joining(request, Some("player@example.com"), false).await;
    assert!(matches!(responses.last(), Some(ResponseMsg::Error(_))), "{responses:?}");
  }
}
