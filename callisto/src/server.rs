//! This module contains the server state and related types.
//! `Server` is the state of one running game (server), including all entities and their initial state
//! (for reverting).
//! `GameTable` holds every running game by its unique id: its `Server`, the scenario it was made from, and
//! the details of each player in it. Removing a game's entry removes everything the table knows about it.
// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::expect_used, clippy::iter_over_hash_type, clippy::clone_on_ref_ptr)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rand::rngs::SmallRng;
use rand::SeedableRng;

use crate::entity::Entities;
use crate::payloads::{
  email_to_display_name, AddShipMsg, CaptainActionMsg, CaptainActionResult, EffectMsg, Role, RoundSummary, SetDisguise,
  UserData,
};
use crate::ship::{get_ship_templates_snapshot, Controller, ShipDesignTemplate};
use crate::{error, info, warn, LOG_SCENARIO_ACTIVITY};
use tracing::{event, Level};

/// How long a game that everyone has exited is kept before it is removed.
const EXITED_GAME_LIFETIME: Duration = Duration::from_mins(5);

/// How long a game is kept with nobody connected, when people still hold
/// places in it. Long enough to sit out any network trouble.
const DISCONNECTED_GAME_LIFETIME: Duration = Duration::from_hours(2);

/// How a game rolls its dice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Dice {
  /// Unpredictably, as in play.
  #[default]
  Random,
  /// The same dice for every round and every captain's check: what the tests
  /// expect.
  Fixed,
  /// Each round's dice from this seed and the round number, so that a game can
  /// be played again but no two rounds or seeds roll alike. A captain's check
  /// rolls as [`Dice::Fixed`] does. For training and the AI's trial games.
  Seeded(u64),
}

impl Dice {
  /// The dice for one round.
  ///
  /// # Arguments
  /// * `round` - The round's number.
  ///
  /// # Returns
  /// A random number generator, at its start.
  fn for_round(self, round: u32) -> SmallRng {
    match self {
      Dice::Seeded(seed) => SmallRng::seed_from_u64(seed.wrapping_mul(1_000_003).wrapping_add(u64::from(round))),
      Dice::Random | Dice::Fixed => self.for_check(),
    }
  }

  /// The dice for a check made between rounds.
  ///
  /// # Returns
  /// A random number generator, at its start.
  fn for_check(self) -> SmallRng {
    match self {
      Dice::Random => SmallRng::from_entropy(),
      Dice::Fixed | Dice::Seeded(_) => SmallRng::seed_from_u64(0),
    }
  }
}

/// Represents a distinct server created for a running scenario.
/// It holds a unique ID for the server (generated randomly)
/// as well as the state of the server - the entities - as the
/// initial state of the server - a static version of entities on creation.
pub struct Server {
  // Unique random ID for this server
  pub id: String,
  pub entities: Mutex<Entities>,
  pub initial_scenario: Entities,
  ship_templates: Arc<HashMap<String, Arc<ShipDesignTemplate>>>,
  /// This game's record, when games are being recorded.
  log: std::sync::OnceLock<crate::game_log::GameLog>,
  /// Whether AI crews can be used in this game. Chosen when it is created,
  /// by a user the users file allows; see `with_ai`.
  ai_enabled: bool,
  /// How the game rolls its dice.
  dice: Dice,
}

/// Every running game, by its id.
#[derive(Default)]
pub struct GameTable {
  games: HashMap<String, Game>,
}

/// One running game and who is in it.
struct Game {
  server: Arc<Server>,
  /// File name of the scenario the game was made from; empty if none.
  scenario: String,
  /// The players, by session key. A person whose connection drops stays here,
  /// so that they can come back until the game expires.
  members: HashMap<String, MemberEntry>,
  /// Places given up in one browser tab that another tab may still want, by
  /// session key. They count for nothing unless [`GameTable::reclaim`]ed.
  set_aside: HashMap<String, MemberEntry>,
  /// When a person was last known to be in the game.
  last_attended: Instant,
}

/// Whether this player is refereeing; see [`crate::payloads::is_referee`].
fn is_referee(entry: &MemberEntry) -> bool {
  crate::payloads::is_referee(&entry.roles, entry.holds_ships())
}

/// Represents a player's entry in the server membership table.
/// Note two players could have the same email (same account) but
/// would then have different session keys.
pub(crate) struct MemberEntry {
  pub(crate) email: String,
  pub(crate) roles: Vec<Role>,
  pub(crate) ship: Option<String>,
  /// Further ships this player answers for. Their one ready flag covers all
  /// of them.
  ships: Vec<String>,
  /// Set by the player, cleared for everyone when the round advances.
  ready: bool,
  /// The player has asked that rounds not advance on their own: the game is
  /// over on their screen and they have not yet said what next.
  holding: bool,
  /// When they took this place in the game. Changing station keeps it.
  joined: Instant,
}

impl MemberEntry {
  fn holds_ships(&self) -> bool {
    self.ship.is_some() || !self.ships.is_empty()
  }
}

impl PartialEq for Server {
  fn eq(&self, other: &Self) -> bool {
    self.id == other.id
  }
}

/// Represents a distinct server created for a scenario.
/// It holds a unique ID for the server (generated randomly)
/// as well as the state of the server - the entities - as the
/// initial state of the server - a static version of entities on creation.
impl Server {
  /// Create a new server with a id (usually random but created at the client) and a scenario name.
  ///
  /// # Panics
  /// Panics if the scenario file cannot be loaded (doesn't exist, etc.).
  #[must_use]
  pub async fn new(id: &str, scenario_name: &str) -> Self {
    let ship_templates = get_ship_templates_snapshot();
    let initial_scenario = if scenario_name.is_empty() {
      Entities::new()
    } else {
      Entities::load_from_file_with_ship_templates(scenario_name, ship_templates.clone())
        .await
        .unwrap_or_else(|e| {
          warn!("Issue loading scenario file {scenario_name}: {e}");
          Entities::new()
        })
    };
    Self::with_scenario(id, initial_scenario, ship_templates)
  }

  /// A server for a scenario already loaded: what a trainer that plays the
  /// same scenario many times uses, loading the file once.
  ///
  /// # Panics
  /// Panics if the scenario has dangling references (a missile's target or a
  /// planet's primary that is not in it).
  #[must_use]
  pub fn from_scenario(id: &str, scenario: &Entities) -> Self {
    let initial_scenario = scenario
      .deep_copy()
      .expect("Server::from_scenario: the scenario has dangling references");
    Self::with_scenario(id, initial_scenario, get_ship_templates_snapshot())
  }

  fn with_scenario(
    id: &str, initial_scenario: Entities, ship_templates: Arc<HashMap<String, Arc<ShipDesignTemplate>>>,
  ) -> Self {
    // `deep_copy` returns an error on dangling references inside the
    // scenario file (missile target / planet primary). At Server::new
    // time this is a hard-failure: the file is malformed and the scenario
    // wouldn't function. Panic with the error so the bad file is obvious
    // — the higher-level scenario load already swallows broken files
    // and logs them; this expect path is only reachable in tests with
    // hand-built `Entities`.
    let live_copy = initial_scenario
      .deep_copy()
      .expect("Server::new: initial scenario has dangling references; check the scenario file");
    Server {
      id: id.to_string(),
      entities: Mutex::new(live_copy),
      initial_scenario,
      ship_templates,
      log: std::sync::OnceLock::new(),
      ai_enabled: false,
      dice: Dice::default(),
    }
  }

  /// Choose how the game rolls its dice, which is [`Dice::Random`] otherwise.
  ///
  /// # Arguments
  /// * `dice` - How to roll from now on.
  ///
  /// # Returns
  /// The game, changed.
  #[must_use]
  pub fn with_dice(mut self, dice: Dice) -> Self {
    self.dice = dice;
    self
  }

  /// Make AI crews usable in this game, or not. Without them, a ship the
  /// scenario file hands to the AI is crewed by people instead -- in the game
  /// and in the copy a reset goes back to -- so no AI is ever asked to play.
  #[must_use]
  pub fn with_ai(mut self, enabled: bool) -> Self {
    self.ai_enabled = enabled;
    if !enabled {
      let to_people_one = |ship: &mut crate::ship::Ship| {
        ship.controller = Controller::Human;
        ship.ai_report = None;
        for craft in &mut ship.embarked {
          craft.controller = Controller::Human;
          craft.ai_report = None;
        }
      };
      let to_people = |entities: &mut Entities| {
        for ship in entities.ships.values_mut() {
          to_people_one(ship);
        }
        entities.reserves.iter_mut().for_each(to_people_one);
      };
      to_people(&mut self.initial_scenario);
      to_people(self.entities.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner));
    }
    self
  }

  /// Hand exactly `ships` to the AI and every other ship to people, in play
  /// and in what a reset goes back to: the choice made on the new-game
  /// screen. A name that is no ship here is ignored.
  #[must_use]
  pub fn with_ai_ships(mut self, ships: &[String]) -> Self {
    // The craft aboard a carrier are chosen on the same screen, by name,
    // and launch under whoever was given them.
    let assign_one = |ship: &mut crate::ship::Ship| {
      ship.controller = if ships.contains(&crate::entity::Entity::get_name(ship).to_string()) {
        Controller::Ai
      } else {
        ship.ai_report = None;
        Controller::Human
      };
    };
    let assign_with_craft = |ship: &mut crate::ship::Ship| {
      assign_one(ship);
      ship.embarked.iter_mut().for_each(assign_one);
    };
    // Reserves too: the corsair the referee releases later is crewed as the
    // new-game screen said.
    let assign = |entities: &mut Entities| {
      for ship in entities.ships.values_mut() {
        assign_with_craft(ship);
      }
      entities.reserves.iter_mut().for_each(assign_with_craft);
    };
    assign(&mut self.initial_scenario);
    assign(self.entities.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner));
    self
  }

  /// Whether AI crews can be used in this game.
  #[must_use]
  pub fn ai_enabled(&self) -> bool {
    self.ai_enabled
  }

  /// Start recording this game in `dir`, from the world as it is now. Does
  /// nothing if it is already being recorded or the record cannot be opened.
  pub fn start_log(&self, dir: &str, scenario: &str) {
    if self.log.get().is_some() {
      return;
    }
    let Ok(world) = self.entities.lock() else {
      return;
    };
    match crate::game_log::GameLog::start(dir, &self.id, scenario, &world) {
      Ok(log) => {
        let _ = self.log.set(log);
      }
      Err(e) => tracing::warn!("(Server.start_log) Not recording {}: {e}", self.id),
    }
  }

  /// This game's record, if it is being recorded.
  #[must_use]
  pub fn log(&self) -> Option<&crate::game_log::GameLog> {
    self.log.get()
  }

  /// Get the ID of the server.
  #[must_use]
  pub fn get_id(&self) -> &str {
    self.id.as_str()
  }

  /// Puts the game back as it was when it started.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if the starting scenario names something that is not in
  /// it, or if the game's lock is broken.
  pub fn reset(&self) -> Result<String, String> {
    info!("(Server.reset) Resetting game {}.", self.get_id());
    self.initial_scenario.deep_copy_into(&mut *self.world()?)?;
    Ok("Server reset.".to_string())
  }

  /// Adds a ship as a player asks: see [`Entities::place_ship`].
  ///
  /// # Arguments
  /// * `ship` - The ship.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if there is no such design, the ship is refused, or the
  /// game's lock is broken.
  ///
  /// # Panics
  /// Panics if the ship designs have not been loaded.
  pub fn add_ship(&self, ship: AddShipMsg) -> Result<String, String> {
    let design = self
      .get_ship_template(&ship.design)
      .ok_or_else(|| format!("Could not find design {}.", ship.design))?;
    self.world()?.place_ship(ship, &design)
  }

  /// Picks what a ship's holographic hull shows: see [`Entities::set_disguise`].
  ///
  /// # Arguments
  /// * `request` - The ship, and her disguise or none.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if the disguise is refused or the game's lock is broken.
  pub fn set_disguise(&self, request: &SetDisguise) -> Result<String, String> {
    let design = request
      .disguise
      .as_ref()
      .and_then(|wanted| self.get_ship_template(&wanted.design));
    self.world()?.set_disguise(request, design)
  }

  /// Locks the game's world, for reading or changing.
  ///
  /// # Returns
  /// The ships, planets and missiles, locked until the guard is dropped.
  ///
  /// # Errors
  /// Returns an error meant for the player if an earlier panic broke the lock
  /// and may have left the world half changed.
  pub fn world(&self) -> Result<MutexGuard<'_, Entities>, String> {
    self.entities.lock().map_err(|e| {
      error!("(Server.world) Game {} can't be used: {e}", self.get_id());
      "This game can't continue after an internal error.".to_string()
    })
  }

  /// Copies the game's world.
  ///
  /// # Returns
  /// The world as it is now.
  ///
  /// # Errors
  /// Returns an error if the world names something that is not in it, such as
  /// a planet's primary, or if the game's lock is broken.
  pub fn clone_entities(&self) -> Result<Entities, String> {
    self.world()?.deep_copy()
  }

  /// Plays one round: see [`Entities::play_round`].
  ///
  /// # Returns
  /// What happened in the round, in the order players are shown it, and the
  /// round's summary.
  ///
  /// # Errors
  /// Returns an error if the game's lock is broken.
  pub fn play_round(&self) -> Result<(Vec<EffectMsg>, RoundSummary), String> {
    let mut world = self.world()?;
    let mut rng = self.dice.for_round(world.round);
    Ok(world.play_round(&mut rng, true))
  }

  /// [`Self::play_round`] without adding up the round, for training, which
  /// plays millions of rounds nobody reads a summary of.
  ///
  /// # Returns
  /// What happened in the round, in the order players are shown it.
  ///
  /// # Errors
  /// Returns an error if the game's lock is broken.
  pub fn update(&self) -> Result<Vec<EffectMsg>, String> {
    let mut world = self.world()?;
    let mut rng = self.dice.for_round(world.round);
    Ok(world.play_round(&mut rng, false).0)
  }

  /// Makes a captain's leadership check: see [`Entities::captain_action`].
  ///
  /// # Arguments
  /// * `msg` - The captain's ship.
  ///
  /// # Returns
  /// The points the check earned and a description of the roll.
  ///
  /// # Errors
  /// Returns an error if the game's lock is broken.
  pub fn captain_action(&self, msg: &CaptainActionMsg) -> Result<CaptainActionResult, String> {
    Ok(self.world()?.captain_action(msg, &mut self.dice.for_check()))
  }

  /// Look up a ship design by name.
  ///
  /// Checks the per-Server snapshot first (so designs known at scenario
  /// load time keep working even if a watcher reload mutates the global
  /// registry), then falls back to the live global registry. The fallback
  /// is what lets the user place a ship from a design that was uploaded
  /// AFTER the scenario was created — without it, `add_ship` would fail
  /// with "Could not find design X" for any post-creation upload, even
  /// though X appears in the live dropdown.
  #[must_use]
  pub fn get_ship_template(&self, design_name: &str) -> Option<Arc<ShipDesignTemplate>> {
    self
      .ship_templates
      .get(design_name)
      .cloned()
      .or_else(|| get_ship_templates_snapshot().get(design_name).cloned())
  }
}

impl GameTable {
  /// Create a table with no games.
  ///
  /// # Returns
  /// The empty table.
  #[must_use]
  pub fn new() -> Self {
    Self::default()
  }

  /// Add a game with nobody in it yet, replacing any with the same id.
  ///
  /// # Arguments
  /// * `server` - The game, which supplies the id.
  /// * `scenario` - File name of the scenario it was made from; empty if none.
  pub fn insert(&mut self, server: Arc<Server>, scenario: &str) {
    self.games.insert(
      server.get_id().to_string(),
      Game {
        server,
        scenario: scenario.to_string(),
        members: HashMap::new(),
        set_aside: HashMap::new(),
        last_attended: Instant::now(),
      },
    );
  }

  /// Look up a running game.
  ///
  /// # Arguments
  /// * `server_id` - The game's id.
  ///
  /// # Returns
  /// The game, or `None` if there is none by that id or it has expired.
  #[must_use]
  pub fn get(&self, server_id: &str) -> Option<&Arc<Server>> {
    self.games.get(server_id).map(|game| &game.server)
  }

  /// Look up one player's entry in a game, to change it.
  ///
  /// # Arguments
  /// * `server_id` - The game's id.
  /// * `session_key` - The player's session key.
  ///
  /// # Returns
  /// The entry, or `None` if the game has expired or the player is not in it.
  fn member_mut(&mut self, server_id: &str, session_key: &str) -> Option<&mut MemberEntry> {
    self.games.get_mut(server_id)?.members.get_mut(session_key)
  }

  /// Add a player to a game, or change the station of one already in it.
  /// Does nothing if the game has expired.
  ///
  /// # Arguments
  /// * `server_id` - The game's id.
  /// * `session_key` - The player's session key.
  /// * `email` - The player's email.
  /// * `roles` - The stations they hold.
  /// * `ship` - The ship they hold them on, if any.
  pub fn update(&mut self, server_id: &str, session_key: &str, email: &str, roles: Vec<Role>, ship: Option<String>) {
    let Some(game) = self.games.get_mut(server_id) else {
      error!("(GameTable.update) There is no game {server_id}.");
      return;
    };

    // Changing station is not un-readying: a player who has said they are done
    // and then swaps seats is still done.
    let existing = game.members.get(session_key);
    let ready = existing.is_some_and(|entry| entry.ready);
    let holding = existing.is_some_and(|entry| entry.holding);
    // Nor is it giving up the other ships you answer for; `set_ships` does that.
    let ships = existing.map_or_default(|entry| entry.ships.clone());
    let joined = existing.map_or_else(Instant::now, |entry| entry.joined);
    game.set_aside.remove(session_key);
    game.members.insert(
      session_key.to_string(),
      MemberEntry {
        email: email.to_string(),
        roles,
        ship,
        ships,
        ready,
        holding,
        joined,
      },
    );
  }

  /// Set the further ships a player answers for, beyond their own console's.
  pub fn set_ships(&mut self, server_id: &str, session_key: &str, ships: Vec<String>) {
    if let Some(entry) = self.member_mut(server_id, session_key) {
      entry.ships = ships;
    }
  }

  /// Find the game a returning player is in, so that they take up their own
  /// place in it again rather than a second one.
  ///
  /// One browser can hold places in several games, a tab in each. The tab that
  /// comes back is most likely the one whose game has no connection from that
  /// browser, and after that the one that joined its game last.
  ///
  /// # Arguments
  /// * `key` - The player's session key.
  /// * `connected` - Ids of the games that a live connection with that key is in.
  ///
  /// # Returns
  /// The game and the player's entry in it, or `None` if they are in no game.
  #[cfg(any(feature = "server", test))]
  pub(crate) fn find_scenario_info_by_session_key(
    &self, key: &str, connected: &HashSet<&str>,
  ) -> Option<(&Arc<Server>, &MemberEntry)> {
    self
      .games
      .values()
      .filter_map(|game| game.members.get(key).map(|entry| (&game.server, entry)))
      .max_by_key(|(server, entry)| (!connected.contains(server.get_id()), entry.joined))
  }

  /// Remove a player from a game. Does nothing if the game has expired or the
  /// player is not in it.
  ///
  /// # Arguments
  /// * `server_id` - The game to leave.
  /// * `session_key` - The player's session key.
  ///
  /// # Returns
  /// The entry removed, if there was one.
  pub(crate) fn remove(&mut self, server_id: &str, session_key: &str) -> Option<MemberEntry> {
    let game = self.games.get_mut(server_id)?;
    let entry = game.members.remove(session_key)?;
    if game.members.is_empty() {
      game.last_attended = Instant::now();
    }
    Some(entry)
  }

  /// Remove a player from a game, keeping their place aside in case another
  /// of their tabs turns out to be in the game still.
  ///
  /// # Arguments
  /// * `server_id` - The game to leave.
  /// * `session_key` - The player's session key.
  pub fn set_aside(&mut self, server_id: &str, session_key: &str) {
    if let Some(entry) = self.remove(server_id, session_key) {
      if let Some(game) = self.games.get_mut(server_id) {
        game.set_aside.insert(session_key.to_string(), entry);
      }
    }
  }

  /// Put a player back in the place that [`Self::set_aside`] kept for them.
  ///
  /// # Arguments
  /// * `server_id` - The game.
  /// * `session_key` - The player's session key.
  ///
  /// # Returns
  /// Whether there was a place to put them back in.
  pub fn reclaim(&mut self, server_id: &str, session_key: &str) -> bool {
    let Some(game) = self.games.get_mut(server_id) else {
      return false;
    };
    let Some(entry) = game.set_aside.remove(session_key) else {
      return false;
    };
    game.members.insert(session_key.to_string(), entry);
    true
  }

  /// List the players in a game, as clients are shown them.
  ///
  /// # Arguments
  /// * `server_id` - The game to list.
  ///
  /// # Returns
  /// One entry for each player, or none if the game has expired.
  #[must_use]
  pub fn get_user_context(&self, server_id: &str) -> Vec<UserData> {
    self
      .games
      .get(server_id)
      .into_iter()
      .flat_map(|game| game.members.values())
      .map(|entry| UserData {
        display_name: email_to_display_name(&entry.email),
        roles: entry.roles.clone(),
        ship: entry.ship.clone(),
        ships: entry.ships.clone(),
        ready: entry.ready,
      })
      .collect()
  }

  /// Mark one player ready, or not. Returns false if they are not in the
  /// server, which means the caller has nothing to tell anyone about.
  pub fn set_ready(&mut self, server_id: &str, session_key: &str, ready: bool) -> bool {
    self.member_mut(server_id, session_key).is_some_and(|entry| {
      entry.ready = ready;
      true
    })
  }

  /// Hold the rounds, or release them: while anyone in the server holds,
  /// they do not advance on their own. Returns false for a stranger.
  pub fn set_holding(&mut self, server_id: &str, session_key: &str, holding: bool) -> bool {
    self.member_mut(server_id, session_key).is_some_and(|entry| {
      entry.holding = holding;
      true
    })
  }

  /// Clear everyone's ready flag, for the start of a new round.
  pub fn clear_ready(&mut self, server_id: &str) {
    if let Some(game) = self.games.get_mut(server_id) {
      for entry in game.members.values_mut() {
        entry.ready = false;
      }
    }
  }

  /// Whether the round should advance on its own: nobody is refereeing or
  /// holding the rounds, at least one player holds a ship, and every player
  /// holding a ship has said Ready.
  ///
  /// Observers are not asked -- they have no orders to give. With a referee
  /// this is always false: the referee presses Next Round, as before.
  #[must_use]
  pub fn everyone_ready(&self, server_id: &str) -> bool {
    self.games.get(server_id).is_some_and(|game| {
      let mut crews = game.members.values().filter(|entry| entry.holds_ships()).peekable();
      !game.members.values().any(|entry| is_referee(entry) || entry.holding)
        && crews.peek().is_some()
        && crews.all(|entry| entry.ready)
    })
  }

  /// Whether anyone in this server is refereeing.
  #[must_use]
  pub fn has_referee(&self, server_id: &str) -> bool {
    self
      .games
      .get(server_id)
      .is_some_and(|game| game.members.values().any(is_referee))
  }

  /// List the running games, as the lobby shows them.
  ///
  /// # Returns
  /// Each game's id and the file name of its scenario, in no particular order.
  #[must_use]
  pub fn current_scenario_list(&self) -> Vec<(String, String)> {
    self
      .games
      .iter()
      .map(|(id, game)| (id.clone(), game.scenario.clone()))
      .collect()
  }

  /// Remove every game that everyone exited five minutes ago, or that nobody
  /// has been connected to for two hours.
  ///
  /// The longer limit is for people who have lost their connection. They keep
  /// their places, so that they can come back to the game.
  ///
  /// # Arguments
  /// * `attended` - Ids of the games that a person is connected to. AI crews
  ///   don't count.
  /// * `now` - The current time.
  ///
  /// # Returns
  /// The ids of the games removed, in no particular order.
  pub fn remove_expired(&mut self, attended: &HashSet<&str>, now: Instant) -> Vec<String> {
    self
      .games
      .extract_if(|id, game| {
        if attended.contains(id.as_str()) {
          game.last_attended = now;
        }
        let lifetime = if game.members.is_empty() {
          EXITED_GAME_LIFETIME
        } else {
          DISCONNECTED_GAME_LIFETIME
        };
        now.saturating_duration_since(game.last_attended) > lifetime
      })
      .map(|(id, _game)| {
        event!(
          target: LOG_SCENARIO_ACTIVITY,
          Level::INFO,
          scenario = id,
          action = "expire"
        );
        id
      })
      .collect()
  }
}

#[cfg(test)]
mod ai_tests {
  use super::Server;
  use crate::entity::{Entities, Vec3};
  use crate::ship::{config_test_ship_templates, get_ship_template, Controller};
  use cgmath::Zero;

  fn with_an_ai_ship(entities: &mut Entities) {
    let design = get_ship_template("Buccaneer").unwrap();
    entities.add_ship("Pirate".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.ships.get_mut("Pirate").unwrap().controller = Controller::Ai;
  }

  /// A game started without AI crews hands any ship its scenario gave the AI
  /// to people instead, in play and in what a reset goes back to.
  #[tokio::test]
  async fn a_game_without_ai_crews_has_no_ai_ships() {
    config_test_ship_templates().await;
    let mut server = Server::new("game", "").await;
    with_an_ai_ship(&mut server.initial_scenario);
    with_an_ai_ship(server.entities.get_mut().unwrap());
    let server = server.with_ai(false);
    assert!(!server.ai_enabled());
    assert_eq!(server.initial_scenario.ships["Pirate"].controller, Controller::Human);
    assert_eq!(server.world().unwrap().ships["Pirate"].controller, Controller::Human);
  }

  /// A reset puts a launched craft back in her berth, and the new-game
  /// screen's choice reaches the craft aboard.
  #[tokio::test]
  async fn a_reset_puts_the_craft_back_aboard() {
    config_test_ship_templates().await;
    let server = Server::new("game", "./tests/scenarios/carrier-fleet.json")
      .await
      .with_ai_ships(&["Sirocco".to_string(), "Gale 01".to_string()]);
    {
      let mut entities = server.world().unwrap();
      let craft = entities
        .ships
        .get_mut("Sirocco")
        .unwrap()
        .release("Gale 01", Vec3::zero())
        .unwrap();
      assert_eq!(craft.controller, Controller::Ai, "chosen for the AI in her berth");
      entities.ships.insert("Gale 01".to_string(), craft);
      assert_eq!(entities.ships["Sirocco"].embarked.len(), 79);
    }
    server.reset().unwrap();
    let entities = server.world().unwrap();
    assert!(!entities.ships.contains_key("Gale 01"));
    let sirocco = &entities.ships["Sirocco"];
    assert_eq!(sirocco.embarked.len(), 80);
    let gale = sirocco.craft_aboard("Gale 01").unwrap();
    assert_eq!(gale.controller, Controller::Ai);
    assert_eq!(sirocco.craft_aboard("Gale 02").unwrap().controller, Controller::Human);
  }

  /// The new-game screen's choice decides who crews each ship, whatever the
  /// scenario file said, in play and after a reset.
  #[tokio::test]
  async fn the_ships_chosen_for_the_ai_are_the_ai_s() {
    config_test_ship_templates().await;
    let mut server = Server::new("game", "").await;
    let design = get_ship_template("Buccaneer").unwrap();
    for entities in [&mut server.initial_scenario, server.entities.get_mut().unwrap()] {
      with_an_ai_ship(entities);
      entities.add_ship("Merchant".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    }
    let server = server.with_ai(true).with_ai_ships(&["Merchant".to_string()]);
    let controller = |entities: &Entities, ship: &str| entities.ships[ship].controller;
    assert_eq!(controller(&server.initial_scenario, "Merchant"), Controller::Ai);
    assert_eq!(controller(&server.initial_scenario, "Pirate"), Controller::Human);
    let now = server.world().unwrap();
    assert_eq!(controller(&now, "Merchant"), Controller::Ai);
    assert_eq!(controller(&now, "Pirate"), Controller::Human);
  }

  #[tokio::test]
  async fn a_game_with_ai_crews_keeps_them() {
    config_test_ship_templates().await;
    let mut server = Server::new("game", "").await;
    with_an_ai_ship(server.entities.get_mut().unwrap());
    let server = server.with_ai(true);
    assert!(server.ai_enabled());
    assert_eq!(server.world().unwrap().ships["Pirate"].controller, Controller::Ai);
  }
}

#[cfg(test)]
mod membership_tests {
  use super::{GameTable, Role, Server, DISCONNECTED_GAME_LIFETIME, EXITED_GAME_LIFETIME};
  use crate::entity::Entities;
  use std::collections::{HashMap, HashSet};
  use std::sync::Arc;
  use std::time::{Duration, Instant};

  /// Add an empty game called `id`.
  fn add_game(games: &mut GameTable, id: &str, scenario: &str) {
    let server = Server::with_scenario(id, Entities::new(), Arc::new(HashMap::new()));
    games.insert(Arc::new(server), scenario);
  }

  fn table_with_two() -> GameTable {
    let mut members = GameTable::new();
    add_game(&mut members, "scenario-1", "Treasure 1");
    members.update("scenario-1", "key-gm", "gm@example.com", vec![Role::General], None);
    members.update(
      "scenario-1",
      "key-pilot",
      "pilot@example.com",
      vec![Role::Pilot],
      Some("Executor".to_string()),
    );
    members
  }

  #[test]
  fn ready_is_per_player_and_cleared_for_the_round() {
    let mut members = table_with_two();
    assert!(members.set_ready("scenario-1", "key-pilot", true));
    let readies: Vec<bool> = members.get_user_context("scenario-1").iter().map(|user| user.ready).collect();
    assert_eq!(readies.iter().filter(|ready| **ready).count(), 1);

    members.clear_ready("scenario-1");
    assert!(members.get_user_context("scenario-1").iter().all(|user| !user.ready));
  }

  /// Changing station mid-round does not undo saying you are done.
  #[test]
  fn ready_survives_a_role_change() {
    let mut members = table_with_two();
    members.set_ready("scenario-1", "key-pilot", true);
    members.update(
      "scenario-1",
      "key-pilot",
      "pilot@example.com",
      vec![Role::Gunner],
      Some("Executor".to_string()),
    );
    assert!(members
      .get_user_context("scenario-1")
      .iter()
      .any(|user| user.ready && user.ship == Some("Executor".to_string())));
  }

  /// A player with no ship and every station is the referee; a crew is not.
  #[test]
  fn a_referee_is_someone_without_a_ship() {
    let members = table_with_two();
    assert!(members.has_referee("scenario-1"));

    let mut crew_only = GameTable::new();
    add_game(&mut crew_only, "scenario-2", "Treasure 1");
    crew_only.update(
      "scenario-2",
      "key-pilot",
      "pilot@example.com",
      vec![Role::General],
      Some("Executor".to_string()),
    );
    assert!(!crew_only.has_referee("scenario-2"));
  }

  /// With no referee, the round advances once every crew is ready. Observers
  /// are not waited for; a table with nobody holding a ship never advances
  /// itself; and with a referee present it never does either.
  #[test]
  fn everyone_ready_waits_for_every_crew_and_only_without_a_referee() {
    let mut members = GameTable::new();
    add_game(&mut members, "s", "Thebus");
    members.update("s", "key-a", "a@example.com", vec![Role::General], Some("Executor".to_string()));
    members.update(
      "s",
      "key-b",
      "b@example.com",
      vec![Role::General],
      Some("Invigilator".to_string()),
    );
    members.update("s", "key-watch", "w@example.com", vec![Role::Observer], None);
    assert!(!members.everyone_ready("s"));

    members.set_ready("s", "key-a", true);
    assert!(!members.everyone_ready("s"), "one crew still giving orders");
    members.set_ready("s", "key-b", true);
    assert!(members.everyone_ready("s"), "the observer is not waited for");

    members.update("s", "key-gm", "gm@example.com", vec![Role::General], None);
    assert!(!members.everyone_ready("s"), "a referee presses Next Round themselves");

    let mut watchers = GameTable::new();
    add_game(&mut watchers, "w", "Thebus");
    watchers.update("w", "key-watch", "w@example.com", vec![Role::Observer], None);
    assert!(!watchers.everyone_ready("w"), "nobody holds a ship, so nobody is ready");
  }

  /// A connection answering for a whole side -- the AI service, or a human
  /// commanding a team -- is crew, not referee, even holding no console of
  /// its own. Its one ready flag is the whole side's, and a later change of
  /// station does not drop the ships it answers for.
  #[test]
  fn a_connection_can_answer_for_several_ships() {
    let mut members = GameTable::new();
    add_game(&mut members, "s", "Thebus");
    members.update("s", "key-ai", "ai@example.com", vec![Role::General], None);
    assert!(members.has_referee("s"), "holding nothing yet, it looks like a referee");

    members.set_ships("s", "key-ai", vec!["Invigilator".to_string(), "Cicada".to_string()]);
    assert!(!members.has_referee("s"));
    members.update("s", "key-ai", "ai@example.com", vec![Role::Gunner], None);
    let users = members.get_user_context("s");
    assert_eq!(users[0].ships, vec!["Invigilator".to_string(), "Cicada".to_string()]);

    members.update(
      "s",
      "key-crew",
      "c@example.com",
      vec![Role::General],
      Some("Executor".to_string()),
    );
    members.set_ready("s", "key-crew", true);
    assert!(!members.everyone_ready("s"), "the pirates have not said ready");
    members.set_ready("s", "key-ai", true);
    assert!(members.everyone_ready("s"));
  }

  /// A fleet commander is never the referee, even before their team has a
  /// ship to claim, so a table with one does not wait for a Next Round
  /// nobody can press.
  #[test]
  fn a_fleet_commander_is_not_the_referee() {
    let mut members = GameTable::new();
    add_game(&mut members, "s", "Thebus");
    members.update("s", "key-fc", "fc@example.com", vec![Role::FleetCommand], None);
    assert!(!members.has_referee("s"));
    members.set_ships("s", "key-fc", vec!["Executor".to_string()]);
    members.set_ready("s", "key-fc", true);
    assert!(members.everyone_ready("s"), "the commander's one Ready covers the side");
  }

  /// A squadron commander aboard her flagship is a captain who answers for
  /// the whole squadron: not the referee, and one Ready covers every ship.
  #[test]
  fn a_squadron_commander_holds_the_squadron_from_the_flagship() {
    let mut members = GameTable::new();
    add_game(&mut members, "s", "Thebus");
    members.update(
      "s",
      "key-sc",
      "sc@example.com",
      vec![Role::Captain, Role::SquadronCommand],
      Some("Lance 1".to_string()),
    );
    members.set_ships("s", "key-sc", vec!["Lance 1".to_string(), "Lance 2".to_string()]);
    assert!(!members.has_referee("s"));
    members.set_ready("s", "key-sc", true);
    assert!(members.everyone_ready("s"));
  }

  /// A player holding the rounds -- the game over on their screen -- stops
  /// them advancing on their own until they let go.
  #[test]
  fn a_hold_stops_the_rounds_until_released() {
    let mut members = GameTable::new();
    add_game(&mut members, "s", "Thebus");
    members.update(
      "s",
      "key-ai",
      "ai@example.com",
      vec![Role::General],
      Some("Executor".to_string()),
    );
    members.update("s", "key-watcher", "w@example.com", vec![Role::Observer], None);
    members.set_ready("s", "key-ai", true);
    assert!(members.everyone_ready("s"));
    assert!(members.set_holding("s", "key-watcher", true));
    assert!(!members.everyone_ready("s"), "held");
    members.set_holding("s", "key-watcher", false);
    assert!(members.everyone_ready("s"));
  }

  #[test]
  fn setting_ready_for_a_stranger_says_so() {
    let mut members = table_with_two();
    assert!(!members.set_ready("scenario-1", "key-nobody", true));
  }

  /// A game that has expired has no players, and leaving it does nothing.
  #[test]
  fn an_expired_game_is_empty() {
    let mut members = table_with_two();
    members.remove("scenario-2", "key-gm");
    assert!(members.get_user_context("scenario-2").is_empty());
    assert_eq!(members.get_user_context("scenario-1").len(), 2);
  }

  /// Just long enough for a game everyone has exited to expire.
  const LONG_ENOUGH: Duration = EXITED_GAME_LIFETIME.saturating_add(Duration::from_secs(1));

  /// A game everyone has exited goes after five minutes, world and all, and
  /// its name can be used again.
  #[test]
  fn a_game_everyone_has_exited_is_removed_completely() {
    let mut games = table_with_two();
    let world = Arc::downgrade(games.get("scenario-1").unwrap());
    games.remove("scenario-1", "key-gm");
    games.remove("scenario-1", "key-pilot");
    let exited = Instant::now();

    assert_eq!(games.remove_expired(&HashSet::new(), exited).len(), 0, "too soon");
    assert_eq!(
      games.remove_expired(&HashSet::new(), exited + LONG_ENOUGH),
      ["scenario-1".to_string()]
    );
    assert!(games.get("scenario-1").is_none());
    assert_eq!(games.current_scenario_list().len(), 0);
    assert!(world.upgrade().is_none(), "the world is still in memory");
  }

  /// People who lose their connection have not exited, so their game waits
  /// for them, for two hours after the last of them was connected.
  #[test]
  fn a_game_whose_players_lost_their_connections_waits_two_hours() {
    let mut games = table_with_two();
    games.remove("scenario-1", "key-gm");
    let cut_off = Instant::now() + Duration::from_hours(5);
    let attended = HashSet::from(["scenario-1"]);
    assert_eq!(games.remove_expired(&attended, cut_off).len(), 0, "still playing");

    let nearly = cut_off + DISCONNECTED_GAME_LIFETIME;
    assert_eq!(games.remove_expired(&HashSet::new(), nearly).len(), 0);
    let (server, entry) = games.find_scenario_info_by_session_key("key-pilot", &HashSet::new()).unwrap();
    assert_eq!((server.get_id(), entry.email.as_str()), ("scenario-1", "pilot@example.com"));

    // Coming back starts the two hours again.
    assert_eq!(games.remove_expired(&attended, nearly).len(), 0);
    let later = nearly + DISCONNECTED_GAME_LIFETIME;
    assert_eq!(games.remove_expired(&HashSet::new(), later).len(), 0);
    assert_eq!(games.remove_expired(&HashSet::new(), later + LONG_ENOUGH).len(), 1);
    assert!(games.find_scenario_info_by_session_key("key-pilot", &HashSet::new()).is_none());
  }

  /// A browser with places in two games comes back to the one it has no
  /// connection to, or else the one it joined last.
  #[test]
  fn a_returning_player_goes_back_to_the_game_they_dropped_out_of() {
    let mut games = GameTable::new();
    for id in ["first", "second", "third"] {
      add_game(&mut games, id, "");
      games.update(id, "key", "a@example.com", vec![Role::General], None);
    }
    // Changing station is not joining again.
    games.update("first", "key", "a@example.com", vec![Role::Pilot], None);
    let resumed = |connected: &[&str]| {
      let connected = connected.iter().copied().collect();
      let (server, _) = games.find_scenario_info_by_session_key("key", &connected).unwrap();
      server.get_id().to_string()
    };
    assert_eq!(resumed(&[]), "third");
    assert_eq!(resumed(&["third"]), "second");
    assert_eq!(resumed(&["second", "third"]), "first");
    assert_eq!(resumed(&["first", "second", "third"]), "third");
  }

  /// A place set aside counts for nothing, and comes back as it was.
  #[test]
  fn a_place_set_aside_can_be_reclaimed_once() {
    let mut games = table_with_two();
    games.set_aside("scenario-1", "key-gm");
    assert!(!games.has_referee("scenario-1"));
    assert_eq!(games.get_user_context("scenario-1").len(), 1);
    assert!(games.reclaim("scenario-1", "key-gm"));
    assert!(games.has_referee("scenario-1"));
    assert!(!games.reclaim("scenario-1", "key-gm"));
  }

  /// A live connection keeps a game that no place is held in, and the five
  /// minutes start when the connection goes.
  #[test]
  fn a_game_with_a_live_connection_is_kept() {
    let mut games = table_with_two();
    games.remove("scenario-1", "key-gm");
    games.remove("scenario-1", "key-pilot");
    let later = Instant::now() + LONG_ENOUGH;
    assert_eq!(games.remove_expired(&HashSet::from(["scenario-1"]), later).len(), 0);
    assert_eq!(games.remove_expired(&HashSet::new(), later).len(), 0);
    assert_eq!(games.remove_expired(&HashSet::new(), later + LONG_ENOUGH).len(), 1);
  }
}
