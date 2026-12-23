// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used, clippy::wildcard_enum_match_arm, clippy::clone_on_ref_ptr)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::result::Result;
use std::sync::{Arc, Mutex, MutexGuard};

use itertools::multiunzip;
use rand::rngs::SmallRng;
use rand::SeedableRng;

use crate::action::{boost_target_alive, check_action_count, describe_boost, merge, BoostMap, BoostTarget, ShipAction};
use crate::authentication::Authenticator;
use crate::entity::{Entities, Entity};
use crate::flight;
use crate::limits::{
  check_mounts, check_value, check_vector, MAX_DISTANCE, MAX_PLANETS, MAX_PLANET_MASS, MAX_PLANET_RADIUS,
  MAX_PLAN_OPERATIONS, MAX_SPEED,
};
use crate::payloads::{
  AddPlanetMsg, AddShipMsg, AuthResponse, CaptainActionMsg, CaptainActionResult, ChangeRole, CourseMsg, EffectMsg,
  LoginMsg, MessageCategory, PlotCourseMsg, RemoveEntityMsg, RenameEntityMsg, RenameSquadron, Role, RoundSummary,
  SetAiReport, SetOrders, SetPilotActions, SetPlanMsg, SetShipController, SetShipEmissions, SetShipTeam,
  SetSoftwareRunning, SetSquadron, ShipActionMsg, ShipDesignTemplateMsg,
};
use crate::reload::{self, Reload};
use crate::server::Server;
use crate::ship::{
  get_ship_templates_snapshot, spinal_problems, PowerSystem, Ship, ShipDesignTemplate, Team, Weapon, WeaponMount,
};
use crate::summary;
use crate::{debug, error, info, warn};

/// Most weapons we will accept on a single ship.  It exists only so a client
/// cannot ask us to allocate without bound.  Capital ships need room: a
/// Tigress-class dreadnought (High Guard p. 283) carries well over a hundred
/// mounts even once identical weapons are grouped, and a large station more.
const MAX_SHIP_WEAPONS: usize = 256;

/// Check client-supplied armament before it reaches the entity table.
///
/// # Errors
/// Returns an error if the list is too long or holds a turret that isn't
/// single, double or triple.  Anything else panics later in combat resolution
/// when the weapon is named (see `impl From<&Weapon> for String`).
fn validate_weapons(weapons: &[Weapon]) -> Result<(), String> {
  if weapons.len() > MAX_SHIP_WEAPONS {
    return Err(format!(
      "(PlayerManager.add_ship) Ship has {} weapons, more than the limit of {MAX_SHIP_WEAPONS}.",
      weapons.len()
    ));
  }

  weapons
    .iter()
    .find_map(|weapon| match weapon.mount {
      // A turret's size is now the number of guns in it.
      WeaponMount::Turret if !(1..=3).contains(&weapon.guns.len()) => Some(weapon.guns.len()),
      // Every other mount holds exactly one weapon.
      WeaponMount::Barbette
      | WeaponMount::Bay(_)
      | WeaponMount::FixedMount
      | WeaponMount::Battery(_)
      | WeaponMount::Spinal { .. }
        if weapon.guns.len() != 1 =>
      {
        Some(weapon.guns.len())
      }
      _ => None,
    })
    .map_or(Ok(()), |size| {
      Err(format!(
        "(PlayerManager.add_ship) Illegal mount holding {size} weapons; a turret holds 1 to 3 and every other mount exactly 1."
      ))
    })
}

/// `PlayerManager` represents a distinct user connected to the server.
/// It can belong to a single `Server` at a time, or to none.
pub struct PlayerManager {
  // Server holding most importantly the state of the server, shared between all players.
  // The state is entities, if we're in tutorial mode, and the initial state of the server so we can revert.
  // `server` is an [`Option`] because it may not be initialized until later in the server's lifecycle (via a client message).
  pub server: Option<Arc<Server>>,
  // Authenticator for this player.  It contains the session key and email identity of the player.
  authenticator: Box<dyn Authenticator>,
  // Role this player might have assumed
  roles: Vec<Role>,
  // Ship this player may have assumed a crew position on.
  ship: Option<String>,
  // Further ships this connection answers for: a team's commander, or the AI
  // service crewing a side.
  ships: Vec<String>,
  test_mode: bool,
  // Seeds each round's dice from this and the round number, when set. For the
  // AI harness, which needs every game reproducible but no two alike; test
  // mode's fixed seed would roll every round the same.
  seed: Option<u64>,
  // Logged in as a service (the AI) rather than a person.
  service: bool,
}

/// A captain's leadership check, as the log reads it.
///
/// Written here rather than in the client, which used to compose this
/// sentence itself -- prefix, category and all -- out of a structured effect
/// whose structure nothing else used.
fn leadership_message(
  ship_name: &str, roll: Option<u8>, leadership: u8, points: i16, boosts: &[BoostTarget],
) -> EffectMsg {
  let spent = if boosts.is_empty() {
    "nothing to inspire".to_string()
  } else {
    boosts.iter().map(describe_boost).collect::<Vec<_>>().join(", ")
  };

  // A captain who never pressed the button is not a captain who failed.
  let Some(roll) = roll else {
    return EffectMsg::about(
      ship_name,
      MessageCategory::Leadership,
      format!("%s's captain made no leadership roll: {spent}."),
    );
  };

  let content = if points > 0 {
    format!(
      "%s's captain inspires {points} task{}: {spent}.",
      if points == 1 { "" } else { "s" }
    )
  } else {
    "%s's captain inspires nothing this round.".to_string()
  };

  EffectMsg::outcome(ship_name, MessageCategory::Leadership, content, points > 0).rolled(format!(
    "roll {roll} leadership {leadership:+} = {} vs 8",
    i16::from(roll) + i16::from(leadership)
  ))
}

impl PlayerManager {
  /// Create a new player manager.
  #[must_use]
  pub fn new(server: Option<Arc<Server>>, authenticator: Box<dyn Authenticator>, test_mode: bool) -> Self {
    PlayerManager {
      server,
      authenticator,
      test_mode,
      roles: vec![Role::General],
      ship: None,
      ships: vec![],
      seed: None,
      service: false,
    }
  }

  /// Whether this connection is a service (the AI service's crew), not a person.
  #[must_use]
  pub fn is_service(&self) -> bool {
    self.service
  }

  /// Who this connection's orders come from, for the game record: the AI
  /// service, the referee (who holds no ships and is not watching), or a crew.
  #[must_use]
  pub fn giver(&self) -> crate::game_log::By {
    if self.service {
      crate::game_log::By::Ai
    } else if crate::payloads::is_referee(&self.roles, self.holds_ships()) {
      crate::game_log::By::Gm
    } else {
      crate::game_log::By::Human
    }
  }

  /// Roll each round's dice from `seed` and the round number: reproducible,
  /// and different from round to round and seed to seed.
  #[must_use]
  pub fn with_seed(mut self, seed: u64) -> Self {
    self.seed = Some(seed);
    self
  }

  pub fn set_role_ship(&mut self, roles: Vec<Role>, ship: Option<String>) {
    self.roles = roles;
    self.ship = ship;
  }

  pub fn set_server(&mut self, server: Arc<Server>) {
    self.server = Some(server);
  }

  /// The game this player is in.
  ///
  /// # Returns
  /// The server running the game.
  ///
  /// # Errors
  /// Returns an error if the player is not in a game.
  fn server(&self) -> Result<&Server, String> {
    self.server.as_deref().ok_or_else(|| "Join a scenario first.".to_string())
  }

  /// Locks the world of the game this player is in, for reading or changing.
  ///
  /// # Returns
  /// The ships, planets and missiles, locked until the guard is dropped.
  ///
  /// # Errors
  /// Returns an error if the player is not in a game, or if an earlier panic
  /// broke the lock and may have left the world half changed.
  fn entities(&self) -> Result<MutexGuard<'_, Entities>, String> {
    let server = self.server()?;
    server.get_unlocked_entities().map_err(|e| {
      error!("(PlayerManager.entities) Game {} can't be used: {e}", server.get_id());
      "This game can't continue after an internal error.".to_string()
    })
  }

  #[must_use]
  pub fn in_test_mode(&self) -> bool {
    self.test_mode
  }

  #[must_use]
  pub fn get_session_key(&self) -> Option<String> {
    self.authenticator.get_session_key()
  }

  /// Returns a deep clone of the entities, propagating any
  /// `check_references` failure to the caller instead of panicking.
  ///
  /// # Errors
  /// Returns an error if the cloned entities have dangling references
  /// (e.g. a missile targeting a removed ship, or a planet whose primary
  /// no longer exists). Live state should never reach that condition if
  /// `Player::remove` is used correctly, but propagation keeps a buggy
  /// state from crashing the tokio worker.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn clone_entities(&self) -> Result<Entities, String> {
    self.entities()?.deep_copy()
  }

  /// Authenticates a user.
  ///
  /// This function handles the login process by checking the code passed from
  /// Google Authentication. If one doesn't exist it generates a session key.
  /// # Arguments
  /// * `login` - The login message, possibly containing the referral code.
  /// * `session_keys` - The session keys for all connections.  This is a map of session keys to email addresses.  Used here when a user logs in (to update this info)
  ///
  /// # Errors
  /// Returns an error if the user cannot be authenticated. For blacklisted
  /// emails the error string is `"NOT_AUTHORIZED"` (the wire-pinned tag the
  /// FE branches on); other failures use the legacy "Unable to authenticate"
  /// wording.
  pub async fn login(
    &mut self, login: LoginMsg, session_keys: &Arc<Mutex<HashMap<String, Option<String>>>>,
  ) -> Result<AuthResponse, String> {
    info!("(PlayerManager.login) Received and processing login request.",);

    let email = self
      .authenticator
      .authenticate_user(&login.code, session_keys)
      .await
      .map_err(|e| {
        // BlacklistedUserError's Display IS the wire contract: "NOT_AUTHORIZED".
        // Keep it pinned by checking the type rather than relying on the
        // stringified Debug below.
        if e.is::<crate::authentication::BlacklistedUserError>() {
          "NOT_AUTHORIZED".to_string()
        } else {
          warn!("(PlayerManager.login) Unable to authenticate user: {e:?}");
          format!("(PlayerManager.login) Unable to authenticate user: {e:?}")
        }
      })?;

    debug!("(PlayerManager.login) Authenticated user {} with session key.", email);

    Ok(AuthResponse {
      email,
      scenario: None,
      roles: None,
      ship: None,
      // Filled in by the processor, which holds the users file.
      ai_allowed: false,
    })
  }

  /// Log in a service whose token `service_auth` has already believed.
  ///
  /// The connection is then logged in exactly as a person's would be: its
  /// session key maps to the identity, so everything after login -- joining,
  /// taking ships, saying Ready -- works unchanged.
  ///
  /// # Panics
  /// Panics if the session-keys lock is poisoned.
  pub fn service_login(
    &mut self, identity: &str, session_keys: &Arc<Mutex<HashMap<String, Option<String>>>>,
  ) -> AuthResponse {
    let identity = identity.to_string();
    if let Some(session_key) = self.authenticator.get_session_key() {
      session_keys.lock().unwrap().insert(session_key, Some(identity.clone()));
    } else {
      warn!("(PlayerManager.service_login) No session key for {identity}.");
    }
    self.authenticator.set_email(Some(&identity));
    self.service = true;
    info!("(PlayerManager.service_login) Logged in service {identity}.");
    AuthResponse {
      email: identity,
      scenario: None,
      roles: None,
      ship: None,
      ai_allowed: false,
    }
  }

  /// Register a new user. Mirrors `login` but reaches `register_user` on the
  /// authenticator so it can persist the email into the authorized-users
  /// directory. The `Err(String)` carries one of the wire-pinned tags
  /// `NOT_AUTHORIZED`, `ALREADY_REGISTERED`, `AUTH_FAILED`, or
  /// `REGISTRATION_FAILED` — `RegisterError`'s `Display` is the contract.
  ///
  /// # Errors
  /// Returns an error if the user cannot be registered (see above).
  pub async fn register(
    &mut self, msg: LoginMsg, session_keys: &Arc<Mutex<HashMap<String, Option<String>>>>,
  ) -> Result<AuthResponse, String> {
    info!("(PlayerManager.register) Received and processing register request.");

    let email = self
      .authenticator
      .register_user(&msg.code, session_keys)
      .await
      .map_err(|e| e.to_string())?;

    Ok(AuthResponse {
      email,
      scenario: None,
      roles: None,
      ship: None,
      // Filled in by the processor, which holds the users file.
      ai_allowed: false,
    })
  }

  /// Reset a server to its initial configuration.
  ///
  /// # Errors
  /// Returns an error if the user is not in the General role.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn reset(&self) -> Result<String, String> {
    if self.roles.contains(&Role::General) && !self.holds_ships() {
      info!("(PlayerManager.reset) Received and processing reset request: Resetting server!");
      // initial_scenario was validated at scenario-load time, so this
      // shouldn't fail in practice. Propagate the error rather than
      // panicking so a malformed-on-disk scenario surfaces as a clean
      // reset-failure response instead of a worker crash.
      let mut entities = self.entities()?;
      self.server()?.initial_scenario.deep_copy_into(&mut entities)?;
      Ok("Server reset.".to_string())
    } else {
      warn!(
        "(PlayerManager.reset) Received and processing reset request: Ignoring reset request as not in General role."
      );
      Err("Not GM. Cannot reset server!".to_string())
    }
  }

  /// Logs a user out by clearing the session key and email.
  ///
  /// # Arguments
  /// * `session_keys` - The session keys for all connections.  This is a map of session keys to email addresses.  Used here when a user logs out (to remove the session key).
  ///
  /// # Panics
  /// Panics if the lock on `session_keys` cannot be obtained.
  pub fn logout(&mut self, session_keys: &Arc<Mutex<HashMap<String, Option<String>>>>) {
    info!("(PlayerManager.logout) Received and processing logout request.",);
    self.authenticator.set_email(None);
    let mut keys = session_keys.lock().unwrap();
    if let Some(session_key) = self.authenticator.get_session_key() {
      crate::sessions::forget(&session_key);
      keys.remove(&session_key);
    }
  }

  /// Returns true if the user has been validated.
  #[must_use]
  pub fn validated_user(&self) -> bool {
    self.authenticator.validated_user()
  }

  /// Adds a ship to the entities.
  ///
  /// # Arguments
  /// * `ship` - The message containing the parameters for the ship.
  ///
  /// # Errors
  /// Returns an error if the ship design cannot be found or if the requested armament is illegal.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  ///
  /// # Panics
  /// Panics if the ship templates have not been loaded.
  pub fn add_ship(&self, ship: AddShipMsg) -> Result<String, String> {
    info!("(PlayerManager.add_ship) Received and processing add ship request. {:?}", ship);

    // Add the ship to the server
    let design = self
      .server()?
      .get_ship_template(&ship.design)
      .ok_or_else(|| format!("(PlayerManager.add_ship) Could not find design {}.", ship.design))?;

    check_vector("The ship's distance from the origin", ship.position, MAX_DISTANCE)?;
    check_vector("The ship's speed", ship.velocity, MAX_SPEED)?;
    if let Some(weapons) = &ship.weapons {
      validate_weapons(weapons)?;
      check_mounts(weapons)?;
      // A spinal is sized against the hull it is fitted to.
      if let Some(problem) = spinal_problems(weapons, design.displacement, design.tl).first() {
        return Err(format!("(PlayerManager.add_ship) {problem}"));
      }
    }

    if ship.reserve == Some(true) && ship.aboard.is_some() {
      return Err(format!(
        "(PlayerManager.add_ship) {} cannot be both held in reserve and aboard a carrier.",
        ship.name
      ));
    }

    let mut entities = self.entities()?;
    let name = ship.name.clone();
    // A reserve being edited comes onto the plot for the edit, so every change
    // below applies to her as to any ship, and goes back unless told otherwise.
    let was_reserve = match entities.reserves.iter().position(|held| held.get_name() == name) {
      Some(index) => {
        let mut held = entities.reserves.remove(index);
        held.reserve = false;
        entities.ships.insert(name.clone(), held);
        true
      }
      None => false,
    };
    // A berth is checked before the ship exists, so a refusal leaves nothing
    // behind on the plot.
    if let Some(carrier) = &ship.aboard {
      entities
        .berth_check(&name, carrier, design.displacement)
        .map_err(|problem| format!("(PlayerManager.add_ship) {problem}"))?;
    }
    entities.add_ship(ship.name, ship.position, ship.velocity, &design, ship.crew, ship.weapons);

    // Applied after creation rather than threaded through `add_ship`, which
    // already carries six arguments. Absent leaves the normal running state a
    // new ship is built with.
    if ship.active_sensors.is_some()
      || ship.transmitting.is_some()
      || ship.team.is_some()
      || ship.contacts.is_some()
      || ship.features_on.is_some()
      || ship.software.is_some()
      || ship.controller.is_some()
      || ship.orders.is_some()
    {
      if let Some(added) = entities.ships.get_mut(&name) {
        added.set_emissions(ship.active_sensors, ship.transmitting);
        if ship.team.is_some() {
          if added.team != ship.team {
            // A squadron belongs to its team.
            added.squadron = None;
            added.squadron_orders = None;
            added.fleet_orders = None;
          }
          added.team = ship.team;
        }
        if let Some(controller) = ship.controller {
          added.controller = controller;
        }
        if ship.orders.is_some() {
          added.orders = ship.orders.filter(|orders| !orders.trim().is_empty());
        }
        if let Some(contacts) = ship.contacts {
          added.contacts = contacts;
          added.contacts.sort();
        }
        if let Some(software) = ship.software {
          added.software = software;
          // Keep running only what is still aboard and still fits.
          let installed = added.software.clone();
          added.software_running.retain(|package| installed.contains(package));
          for package in &installed {
            if package.always_running() && !added.software_running.contains(package) {
              added.software_running.push(*package);
            }
          }
        }
        if let Some(running) = ship.features_on {
          for index in 0..added.design.features.len() {
            added.set_online(PowerSystem::Feature(index), running.contains(&index));
          }
        }
      }
    }

    // A ship joining a team takes up its fleet's orders.
    if ship.team.is_some() {
      entities.take_up_fleet_orders(&name);
    }

    // Last, so she goes aboard with everything above already set.
    if let Some(carrier) = &ship.aboard {
      entities
        .embark_ship(&name, carrier)
        .map_err(|problem| format!("(PlayerManager.add_ship) {problem}"))?;
    }

    if ship.reserve.unwrap_or(was_reserve) {
      entities
        .hold_in_reserve(&name)
        .map_err(|problem| format!("(PlayerManager.add_ship) {problem}"))?;
    }

    Ok("Add ship action executed".to_string())
  }

  /// Bring a ship held in reserve into play.
  ///
  /// # Errors
  /// Returns an error if there is no such reserve.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn release_reserve(&self, name: &str) -> Result<String, String> {
    self.entities()?.release_reserve(name)
  }

  /// Set or clear where the camera starts when the scenario is opened.
  ///
  /// # Arguments
  /// * `view` - Where the camera starts, or `None` to clear it.
  ///
  /// # Returns
  /// A message for the player that says whether the view was set or cleared.
  ///
  /// # Errors
  /// Returns an error if the player is not in a game, or if the game's lock is
  /// broken.
  pub fn set_opening_view(&self, view: Option<crate::entity::OpeningView>) -> Result<String, String> {
    let mut entities = self.entities()?;
    entities.metadata.camera = view;
    let message = if view.is_some() {
      "Opening view set."
    } else {
      "Opening view cleared."
    };
    Ok(message.to_string())
  }

  /// Start or stop one of a ship's software packages.
  ///
  /// Free, and effective at once: the rules put no combat cost on what the
  /// computer chooses to run. Bandwidth is the only thing that can refuse it.
  ///
  /// # Errors
  /// Returns an error if the ship is unknown, the package is not installed,
  /// or there is not enough Bandwidth left to run it.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn set_software_running(&self, msg: &SetSoftwareRunning) -> Result<String, String> {
    let mut entities = self.entities()?;
    let ship = entities
      .ships
      .get_mut(&msg.ship_name)
      .ok_or_else(|| format!("Cannot set software on unknown ship named '{}'", msg.ship_name))?;
    if ship.set_software_running(msg.software, msg.running) {
      Ok(format!(
        "{} {} {}.",
        msg.ship_name,
        if msg.running { "runs" } else { "stops" },
        msg.software
      ))
    } else if msg.running {
      Err(format!(
        "{} cannot run {}: {} of {} Bandwidth already in use.",
        msg.ship_name,
        msg.software,
        ship.bandwidth_used(),
        ship.processing()
      ))
    } else {
      Err(format!("{} does not have {} installed.", msg.ship_name, msg.software))
    }
  }

  /// Sets the crew actions for a ship.
  ///
  /// # Arguments
  /// * `request` - The message containing the parameters for the ship.
  ///
  /// # Errors
  /// Returns an error if the ship cannot be found.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn set_pilot_actions(&self, request: &SetPilotActions) -> Result<String, String> {
    let mut entities = self.entities()?;

    let ship = entities
      .ships
      .get_mut(&request.ship_name)
      .ok_or("Unable to find ship to set agility for.".to_string())?;

    // Go through each possible action in SetCrewActions, one by one.
    if request.dodge_thrust.is_some() || request.assist_gunners.is_some() {
      ship
        .set_pilot_actions(request.dodge_thrust, request.assist_gunners)
        .map_err(|e| e.get_msg())?;
    }
    if let Some(off) = request.safeties_off {
      ship.safeties_off = off;
    }

    Ok("Set crew action executed".to_string())
  }

  /// Set whether a ship runs its active sensors.
  ///
  /// # Errors
  /// Returns an error if the ship cannot be found.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn set_ship_emissions(&self, request: &SetShipEmissions) -> Result<String, String> {
    let mut entities = self.entities()?;

    let ship = entities
      .ships
      .get_mut(&request.ship_name)
      .ok_or_else(|| format!("Unable to find ship {} to set emissions for.", request.ship_name))?;

    // Hand-off first: it can force transmitting on, and set_emissions honours
    // that, so applying them the other way round would let a request turn
    // hand-off on and transmitting off in the same breath.
    if let Some(handoff) = request.handoff_sensors {
      ship.set_handoff_sensors(handoff);
    }
    let locks_dropped = ship.set_emissions(request.active_sensors, request.transmitting);

    info!(
      "(PlayerManager.set_ship_emissions) {} now has active sensors {}, transmitting {}, hand-off {}.",
      request.ship_name, ship.active_sensors, ship.transmitting, ship.handoff_sensors
    );

    if locks_dropped {
      Ok(format!(
        "{} went dark; its sensor locks drop when the round runs, unless its sensors are back on by then.",
        request.ship_name
      ))
    } else {
      Ok("Set ship emissions executed".to_string())
    }
  }

  /// Mark every ship as having found every other one.
  ///
  /// Scenarios open with no contacts: ships have to find each other, and the
  /// first detection pass runs at the end of the opening round. This is the
  /// hook for authoring a scenario that begins already engaged rather than as
  /// an approach, and for tests that are about something other than
  /// acquisition.
  ///
  /// # Errors
  /// Returns an error if the player is not in a game, or if the game's lock is
  /// broken.
  pub fn establish_initial_contacts(&self) -> Result<(), String> {
    self.entities()?.establish_initial_contacts();
    Ok(())
  }

  /// Set which side a ship is on.
  ///
  /// # Errors
  /// Returns an error if the ship cannot be found.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn set_ship_team(&self, request: &SetShipTeam) -> Result<String, String> {
    let mut entities = self.entities()?;

    let ship = entities
      .ships
      .get_mut(&request.ship_name)
      .ok_or_else(|| format!("Unable to find ship {} to set team for.", request.ship_name))?;

    let changed = ship.team != request.team;
    if changed {
      // A squadron belongs to its team.
      ship.squadron = None;
      ship.squadron_orders = None;
    }
    ship.team = request.team;
    if changed {
      entities.take_up_fleet_orders(&request.ship_name);
    }
    info!(
      "(PlayerManager.set_ship_team) {} is now on team {:?}.",
      request.ship_name, request.team
    );
    Ok("Set ship team executed".to_string())
  }

  /// Put ships in a squadron, or take them out: see [`Entities::set_squadron`].
  ///
  /// # Errors
  /// Returns an error if a ship cannot be found, the ships are on different
  /// teams, the name is unusable, or the squadron would be too big.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn set_squadron(&self, request: &SetSquadron) -> Result<String, String> {
    let mut entities = self.entities()?;
    entities.set_squadron(&request.ships, request.squadron.as_deref())
  }

  /// Rename a team's squadron: see [`Entities::rename_squadron`].
  ///
  /// # Errors
  /// Returns an error if there is no such squadron, the new name is unusable,
  /// or another squadron on the team already has it.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn rename_squadron(&self, request: &RenameSquadron) -> Result<String, String> {
    let mut entities = self.entities()?;
    entities.rename_squadron(request.team, &request.from, &request.to)
  }

  /// Hand a ship to the AI service, or take it back.
  ///
  /// # Errors
  /// Returns an error if the ship cannot be found.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn set_ship_controller(&self, request: &SetShipController) -> Result<String, String> {
    let mut entities = self.entities()?;

    let ship = entities
      .ships
      .get_mut(&request.ship_name)
      .ok_or_else(|| format!("Unable to find ship {} to hand over.", request.ship_name))?;

    ship.controller = request.controller;
    if ship.controller.is_human() {
      ship.ai_report = None;
    }
    info!(
      "(PlayerManager.set_ship_controller) {} is now controlled by {:?}.",
      request.ship_name, request.controller
    );
    Ok("Set ship controller executed".to_string())
  }

  /// Give a ship standing orders, or clear them.
  ///
  /// Blank orders are no orders: an empty text box clears them rather than
  /// leaving the ship holding an empty string an AI would have to interpret.
  ///
  /// # Errors
  /// Returns an error if the ship cannot be found.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn set_orders(&self, request: &SetOrders) -> Result<String, String> {
    let mut entities = self.entities()?;
    entities.set_orders(&request.ship_name, request.scope, request.orders.as_deref())
  }

  /// Record what the AI crewing a ship reports. Only an AI-crewed ship has a
  /// report to give: one for a human ship is refused.
  ///
  /// # Errors
  /// Returns an error if the ship does not exist or is not AI-crewed.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn set_ai_report(&self, request: &SetAiReport) -> Result<String, String> {
    let mut entities = self.entities()?;
    let ship = entities
      .ships
      .get_mut(&request.ship_name)
      .ok_or_else(|| format!("Unable to find ship {} to report on.", request.ship_name))?;
    if ship.controller.is_human() && request.report.is_some() {
      return Err(format!("{} is not AI-crewed.", request.ship_name));
    }
    ship.ai_report.clone_from(&request.report);
    Ok("AI report recorded".to_string())
  }

  /// Gets the current entities and returns them in a `Result`.
  ///
  /// # Errors
  /// Returns an error if the cloned entities have dangling references —
  /// see [`Self::clone_entities`].
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn get_entities(&self) -> Result<Entities, String> {
    self.entities()?.deep_copy()
  }

  /// Get the entities marshalled into JSON
  ///
  /// # Panics
  /// Panics if entities cannot be converted.
  #[cfg(test)]
  #[must_use]
  pub fn get_entities_json(&self) -> String {
    serde_json::to_string(&*self.entities().unwrap()).unwrap()
  }

  /// Gets the ship designs and serializes it to JSON.
  ///
  /// Always returns the LIVE global registry, not the scenario-server's
  /// frozen snapshot. The wire payload feeds the client's design dropdown,
  /// which must reflect the latest set after a watcher reload (e.g. a new
  /// design file added to the bucket). The per-server snapshot is kept for
  /// scenario-internal lookups where stability matters; the wire path does
  /// not need that stability.
  ///
  /// # Panics
  /// Panics if the ship templates have not been loaded.
  #[must_use]
  pub fn get_designs(&self) -> ShipDesignTemplateMsg {
    let templates = get_ship_templates_snapshot();

    // Strip the Arc, etc. from the ShipTemplates before marshalling back.
    let clean_templates: HashMap<String, ShipDesignTemplate> = templates
      .iter()
      .map(|(key, value)| (key.clone(), (*value.clone()).clone()))
      .collect();

    clean_templates
  }

  /// Adds a planet to the entities.
  ///
  /// # Arguments
  /// * `planet` - The message containing the parameters for the planet.
  ///
  /// # Errors
  /// Returns an error if the requested primary planet cannot be found, if the
  /// planet is past the limits in [`crate::limits`], or if its radius or mass
  /// makes no sense.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn add_planet(&self, planet: AddPlanetMsg) -> Result<String, String> {
    info!(
      "(PlayerManager.add_planet) Received and processing add planet request. {:?}",
      planet
    );

    check_vector("The planet's distance from the origin", planet.position, MAX_DISTANCE)?;
    check_value("The planet's radius", planet.radius, MAX_PLANET_RADIUS)?;
    check_value("The planet's mass", planet.mass, MAX_PLANET_MASS)?;
    if planet.radius <= 0.0 || planet.mass < 0.0 {
      return Err("A planet needs a radius above zero, and its mass can't be below zero.".to_string());
    }

    // Add the planet to the server
    let mut entities = self.entities()?;
    if entities.planets.len() >= MAX_PLANETS && !entities.planets.contains_key(&planet.name) {
      return Err(format!("A game can't have more than {MAX_PLANETS} planets."));
    }
    entities.add_planet(
      planet.name,
      planet.position,
      planet.color,
      planet.primary,
      planet.radius,
      planet.mass,
      planet.visual_effects,
    )?;

    Ok("Add planet action executed".to_string())
  }

  /// Removes an entity from the entities, keeping internal references
  /// consistent so a subsequent deep-clone doesn't blow up in
  /// `check_references`.
  ///
  /// * Planets: refused if any other planet's `primary` field references
  ///   this planet. The operator must re-parent (rename) or remove the
  ///   children first. Cascade-orphaning would leave moons floating in
  ///   space silently — preferring an actionable error.
  /// * Ships: also drops any in-flight missile whose `target` was this
  ///   ship. Those missiles can no longer hit anything, and leaving them
  ///   in `entities.missiles` naming a ship that is gone would make every
  ///   later copy of the entities fail.
  /// * Missiles: removed directly; nothing else references them by name.
  ///
  /// # Arguments
  /// * `name` - The name of the entity to remove.
  ///
  /// # Errors
  /// Returns an error if the entity does not exist, or if the entity is a
  /// planet that is the primary of another planet.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn remove(&self, name: &RemoveEntityMsg) -> Result<String, String> {
    let mut entities = self.entities()?;

    if entities.planets.contains_key(name) {
      // Find any planet (excluding the target itself) that orbits this one.
      let dependent = entities
        .planets
        .iter()
        .find(|(other_name, planet)| {
          other_name.as_str() != name.as_str() && planet.primary.as_deref() == Some(name.as_str())
        })
        .map(|(other, _)| other.clone());
      if let Some(child) = dependent {
        let err_msg =
          format!("Cannot remove planet {name}: {child} orbits it as primary. Re-parent or remove children first.");
        warn!("{err_msg}");
        return Err(err_msg);
      }
      entities.planets.remove(name);
      return Ok("Remove action executed".to_string());
    }

    if entities.ships.remove(name).is_some() {
      // Drop any missile that was targeting this ship — its target
      // would otherwise be missing on the next deep-clone. Shared with the
      // combat and jump paths, which used to miss this.
      entities.prune_orphaned_missiles();
      // Nobody keeps a contact or a lock on a ship that is no longer here.
      entities.prune_ship_references();
      return Ok("Remove action executed".to_string());
    }

    if entities.missiles.remove(name).is_some() {
      return Ok("Remove action executed".to_string());
    }

    if let Some(index) = entities.reserves.iter().position(|ship| ship.get_name() == name.as_str()) {
      entities.reserves.remove(index);
      return Ok("Remove action executed".to_string());
    }

    warn!("Unable to find entity named {} to remove", name);
    Err(format!("Unable to find entity named {name} to remove"))
  }

  /// Rename a ship or planet in the active scenario in place. See
  /// [`Entities::rename`] for the semantics and constraints.
  ///
  /// # Errors
  /// Returns an error if the rename fails (collision, empty name,
  /// missing target, missile target, etc.).
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn rename(&self, msg: &RenameEntityMsg) -> Result<String, String> {
    let mut entities = self.entities()?;
    entities.rename(&msg.current, &msg.new_name)
  }

  /// Sets the flight plan for a ship.
  ///
  /// # Arguments
  /// * `plan_msg` - The message containing the parameters for the flight plan.
  ///
  /// # Errors
  /// Returns an error if the flight plan is one that is not legal for this ship (e.g. acceleration is too high),
  /// or has too many operations.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn set_plan(&self, plan_msg: &SetPlanMsg) -> Result<String, String> {
    let mut entities = self.entities()?;
    if plan_msg.plan.operations().len() > MAX_PLAN_OPERATIONS {
      return Err(format!(
        "A flight plan can't have more than {MAX_PLAN_OPERATIONS} burns and falls."
      ));
    }
    // A plan that sets her down must be one she can make: only some ships
    // can land, and only on a planet.
    if let Some(body) = plan_msg.plan.lands_on() {
      entities.check_can_land(&plan_msg.name, body)?;
    }
    entities.check_plan_is_safe(&plan_msg.name, &plan_msg.plan)?;
    entities.set_flight_plan(&plan_msg.name, &plan_msg.plan)?;
    Ok("Set acceleration action executed".to_string())
  }

  /// Merge in new actions (orders) for ships in the next round.  These may come for the same ship from
  /// different clients depending on how the clients are being used.  We save these till the next update action.
  ///
  /// # Arguments
  /// * `actions` - The new orders, listed by ship.
  ///
  /// # Returns
  /// A message for the player who sent the actions.
  ///
  /// # Errors
  /// Returns an error, having added none of them, if there are more than
  /// [`crate::limits`] allows.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn merge_actions(&self, actions: ShipActionMsg) -> Result<String, String> {
    let mut entities = self.entities()?;
    debug!("(/merge_actions) Merging actions: {:?}", actions);
    check_action_count(&entities.actions, &actions)?;
    merge(&mut entities, actions);
    debug!("(/merge_actions) Resulting actions after merge: {:?}", entities.actions);
    Ok("Actions added.".to_string())
  }

  /// Roll the captain's leadership check immediately. Stores the resulting
  /// points on the ship until `reset_temporary_bonuses` clears them at end
  /// of turn. The captain has up to N boosts to apply; assigning more than
  /// N is allowed but only the first N, in the order the captain gave them,
  /// take effect at end of turn: the list is the captain's priorities.
  ///
  /// If the ship is missing, returns a result with `points: 0` and an error
  /// message — the FE renders that the same way as a failed roll.
  ///
  /// # Arguments
  /// * `msg` - The captain's ship.
  ///
  /// # Returns
  /// The points the check earned, which are zero or less for a failed roll,
  /// and a description of the roll for the captain.
  ///
  /// # Errors
  /// Returns an error if the player is not in a game, or if the game's lock is
  /// broken.
  pub fn captain_action(&self, msg: &CaptainActionMsg) -> Result<CaptainActionResult, String> {
    let mut rng = get_rng(self.test_mode);
    let mut entities = self.entities()?;
    let Some(ship) = entities.ships.get_mut(&msg.ship_name) else {
      return Ok(CaptainActionResult {
        ship_name: msg.ship_name.clone(),
        points: 0,
        message: format!("Ship {} not found.", msg.ship_name),
      });
    };
    let leadership = i16::from(ship.get_crew().get_leadership());
    let roll = i16::from(crate::combat::roll_dice(2, &mut rng));
    let points = roll + leadership - 8;
    ship.set_leadership_points(points);

    // Shown the way every other check is: roll, skill, total against 8, and
    // what it bought. The net alone gave a captain no way to tell a bad roll
    // from a low skill.
    let check = format!(
      "leadership check with roll {roll} and skill {leadership:+} for a total of {} against 8",
      roll + leadership
    );
    let message = if points > 0 {
      format!(
        "Captain on {} {check}: can inspire {points} task{}.",
        msg.ship_name,
        if points == 1 { "" } else { "s" },
      )
    } else {
      format!("Captain on {} {check}: cannot boost tasks this turn.", msg.ship_name)
    };

    Ok(CaptainActionResult {
      ship_name: msg.ship_name.clone(),
      points,
      message,
    })
  }

  /// Update all the entities by having actions occur.  This includes all the innate actions for each entity
  /// (e.g. move a ship, planet or missile) as well as new fire actions.
  ///
  /// # Returns
  /// What happened in the round, in the order players are shown it.
  ///
  /// # Errors
  /// Returns an error if the player is not in a game, or if the game's lock is
  /// broken.
  pub fn update(&self) -> Result<Vec<EffectMsg>, String> {
    Ok(self.run_round(false)?.0)
  }

  /// [`Self::update`], returning the round added up as well as its results.
  ///
  /// # Returns
  /// What happened in the round, in the order players are shown it, and the
  /// round's summary.
  ///
  /// # Errors
  /// Returns an error if the player is not in a game, or if the game's lock is
  /// broken.
  pub fn play_round(&self) -> Result<(Vec<EffectMsg>, RoundSummary), String> {
    self.run_round(true)
  }

  /// The round, added up only when `summarise`: training plays millions of
  /// rounds nobody reads a summary of.
  ///
  /// # Arguments
  /// * `summarise` - Whether to add up the round.
  ///
  /// # Returns
  /// What happened in the round, in the order players are shown it, and the
  /// round's summary, which is empty unless `summarise` is set.
  ///
  /// # Errors
  /// Returns an error if the player is not in a game, or if the game's lock is
  /// broken.
  #[allow(clippy::too_many_lines)]
  fn run_round(&self, summarise: bool) -> Result<(Vec<EffectMsg>, RoundSummary), String> {
    // Grab the lock on entities
    let mut entities = self.entities()?;

    let mut rng = self.seed.map_or_else(
      || get_rng(self.test_mode),
      |seed| SmallRng::seed_from_u64(seed.wrapping_mul(1_000_003).wrapping_add(u64::from(entities.round))),
    );

    entities.drop_orders_without_weapons();

    // Phase 0: Resolve queued LeadershipCheck actions to build the BoostMap
    // for this turn. The leadership dice roll itself happens BEFORE end-of-turn
    // (when the captain hits the "Captain Action" button — see
    // `PlayerManager::captain_action`). The rolled effect lives on
    // `ship.leadership_points` until reset_temporary_bonuses clears it. Here
    // we just truncate the captain's queued boost list to the cached N and
    // emit a summary `EffectMsg::LeadershipAction`.
    //
    // Stacking semantics: multiple captains pool boosts via the underlying
    // HashSet — duplicate (same target from two captains) collapses to one
    // +1. Multi-captain stacking is intentionally not supported.
    let mut boost_map: BoostMap = BoostMap::default();
    let mut leadership_effects: Vec<EffectMsg> = Vec::new();
    {
      // Snapshot of the action queue to use for "is this target action still
      // live?" checks. Cloning is cheap relative to a turn cycle.
      let queue_snapshot = entities.actions.clone();
      for (ship_name, ship_actions) in &entities.actions {
        // Defensive: skip leadership checks for ships that don't exist.
        let Some(ship) = entities.ships.get(ship_name) else {
          continue;
        };
        for action in ship_actions {
          let ShipAction::LeadershipCheck { boosts } = action else {
            continue;
          };
          // Pull the pre-rolled leadership effect off the captain's ship. If
          // the captain never hit the button this turn, n is 0 and no boosts
          // apply.
          let n = ship.get_leadership_points();
          let take = if n > 0 { usize::try_from(n).unwrap_or(0) } else { 0 };

          // The first N in the captain's own order, which is their priority:
          // the AI lists its boosts most wanted first, and a human ticks the
          // ones that matter. (They were sorted into a fixed order before,
          // which inspired whichever came first by kind -- an AI captain
          // asking for its guns got its sensor searches.) Repeats and boosts
          // whose action is no longer queued are skipped, not counted.
          let mut ordered: Vec<BoostTarget> = Vec::new();
          for target in boosts {
            if ordered.len() >= take {
              break;
            }
            if !ordered.contains(target) && boost_target_alive(target, &queue_snapshot, &entities.ships) {
              ordered.push(target.clone());
            }
          }
          for t in &ordered {
            boost_map.insert(t.clone());
          }

          // The roll was made when the captain pressed the button and only its
          // net was kept, but points = roll + leadership - 8 exactly, so the
          // dice are recoverable. Not when the button was never pressed: the
          // resolution runs anyway with n = 0, and a roll must not be invented
          // for it.
          let (roll, leadership) = {
            let leadership = ship.get_crew().get_leadership();
            let roll = if ship.has_leadership_rolled() {
              Some(u8::try_from(n + 8 - i16::from(leadership)).unwrap_or(0))
            } else {
              None
            };
            (roll, leadership)
          };
          leadership_effects.push(leadership_message(ship_name, roll, leadership, n, &ordered));
        }
      }

      // A captain who rolled but has nothing queued still gets a line. That is
      // every failed roll -- no points, so nothing to assign -- and a failure
      // matters as much as a success.
      let reported: HashSet<&String> = leadership_effects
        .iter()
        .filter_map(|effect| match effect {
          EffectMsg::Message { ship, .. } => Some(&ship.name),
          _ => None,
        })
        .collect();
      let mut unreported: Vec<(&String, i16, u8)> = entities
        .ships
        .iter()
        .filter(|(name, _)| !reported.contains(name))
        .filter(|(_, ship)| ship.has_leadership_rolled())
        .map(|(name, ship)| (name, ship.get_leadership_points(), ship.get_crew().get_leadership()))
        .collect();
      unreported.sort_unstable_by_key(|(name, ..)| *name);
      let unreported: Vec<EffectMsg> = unreported
        .into_iter()
        .map(|(name, points, leadership)| {
          let roll = Some(u8::try_from(points + 8 - i16::from(leadership)).unwrap_or(0));
          leadership_message(name, roll, leadership, points, &[])
        })
        .collect();
      leadership_effects.extend(unreported);
    }

    let actions = &entities.actions;
    debug!("(/update) Ship actions: {:?}", actions);

    // Sort all the actions by type.  Slice into fire / sensor / jam-missile /
    // point-defense / engineer (Jump is an engineer action, so it lands in
    // the engineer slice).
    //
    // `sensor_actions` covers SensorLock / BreakSensorLock / JamComms — those
    // are inputs to `fire_actions` (lock state feeds to-hit modifiers; comms
    // jam feeds leadership) so they must run pre-fire as today.
    //
    // `jam_missile_actions` is split out because `JamMissiles` operates
    // directly on the live missile pool. It must run AFTER `fire_actions`
    // so it can target missiles launched this same round (close-range
    // engagements where the missile would otherwise impact in the same
    // round it was launched, with no defensive opportunity).
    #[allow(clippy::type_complexity)]
    let (mut fire_actions, sensor_actions, jam_missile_actions, mut point_defense_actions, engineer_actions): (
      Vec<(String, Vec<ShipAction>)>,
      Vec<(String, Vec<ShipAction>)>,
      Vec<(String, Vec<ShipAction>)>,
      Vec<(String, Vec<ShipAction>)>,
      Vec<(String, Vec<ShipAction>)>,
    ) = multiunzip(actions.iter().filter_map(|(ship_name, actions)| {
      if !entities.ships.contains_key(ship_name) {
        warn!("(update) Cannot find ship {} for actions.", ship_name);
        return None;
      }
      let (f_actions, s_actions, j_actions, p_actions, e_actions): (
        Vec<Option<ShipAction>>,
        Vec<Option<ShipAction>>,
        Vec<Option<ShipAction>>,
        Vec<Option<ShipAction>>,
        Vec<Option<ShipAction>>,
      ) = multiunzip(actions.iter().map(|action| match action {
        ShipAction::FireAction { .. } | ShipAction::DeleteFireAction { .. } => {
          (Some(action.clone()), None, None, None, None)
        }
        ShipAction::PointDefenseAction { .. } => (None, None, None, Some(action.clone()), None),
        ShipAction::JamMissiles { .. } => (None, None, Some(action.clone()), None, None),
        ShipAction::BreakSensorLock { .. } | ShipAction::SensorLock { .. } | ShipAction::JamComms { .. } => {
          (None, Some(action.clone()), None, None, None)
        }
        // Engineer actions (including Jump) are deferred to end-of-turn evaluation.
        ShipAction::OverloadDrive { .. }
        | ShipAction::OverloadPlant { .. }
        | ShipAction::Repair { .. }
        // The computer's own repair rides with the engineers' orders: it is
        // resolved in the same end-of-turn pass, and costs nobody an action.
        | ShipAction::ComputerRepair { .. }
        | ShipAction::SetPower { .. }
        | ShipAction::Jump { .. } => (None, None, None, None, Some(action.clone())),
        // LeadershipCheck is consumed in Phase 0 below, so it reaches none of
        // the per-category slices. Nor do the anti-actions, which `merge`
        // consumes and which should never get this far -- but if one slips
        // through it belongs nowhere either.
        // Reloads are worked out per ship below, and applied after fire.
        // A revive is applied as the round ends, below.
        // Flight operations are read before fire (Launch) and resolved
        // after movement (Land), by the flight passes below.
        ShipAction::LeadershipCheck { .. }
        | ShipAction::ReviveWatch { .. }
        | ShipAction::ReloadAction { .. }
        | ShipAction::DeleteReloadAction { .. }
        | ShipAction::Launch { .. }
        | ShipAction::Land { .. }
        | ShipAction::ClearLand
        | ShipAction::ClearSensorAction { .. }
        | ShipAction::ClearEngineerAction { .. }
        | ShipAction::ClearLeadershipCheck => (None, None, None, None, None),
      }));
      Some((
        (ship_name.clone(), f_actions.into_iter().flatten().collect::<Vec<ShipAction>>()),
        (ship_name.clone(), s_actions.into_iter().flatten().collect::<Vec<ShipAction>>()),
        (ship_name.clone(), j_actions.into_iter().flatten().collect::<Vec<ShipAction>>()),
        (ship_name.clone(), p_actions.into_iter().flatten().collect::<Vec<ShipAction>>()),
        (ship_name.clone(), e_actions.into_iter().flatten().collect::<Vec<ShipAction>>()),
      ))
    }));

    // The captains' revives, applied as the round ends so the crew is back
    // for the next one.
    let revives: Vec<(String, u32)> = actions
      .iter()
      .flat_map(|(ship_name, ship_actions)| {
        ship_actions.iter().filter_map(move |action| match action {
          ShipAction::ReviveWatch { count } => Some((ship_name.clone(), *count)),
          _ => None,
        })
      })
      .collect();

    // Who reloads what, from the ships as the round starts. A mount its own
    // gunner is reloading makes no attack and no reaction (Core Rulebook
    // p. 172), so its Fire and Point Defence orders are set aside for the
    // round -- and kept in the queue for the next.
    let mut reload_lines: Vec<EffectMsg> = Vec::new();
    let reloads: Vec<(String, Vec<Reload>)> = actions
      .iter()
      .filter_map(|(ship_name, ship_actions)| {
        let ship = entities.ships.get(ship_name)?;
        let (reloads, mut refused) = reload::assign(ship, ship_actions);
        reload_lines.append(&mut refused);
        (!reloads.is_empty()).then(|| (ship_name.clone(), reloads))
      })
      .collect();
    let reloading: HashMap<String, Vec<usize>> = reloads
      .iter()
      .map(|(ship_name, reloads)| (ship_name.clone(), reload::busy(reloads)))
      .collect();
    for (ship_name, ship_actions) in fire_actions.iter_mut().chain(point_defense_actions.iter_mut()) {
      let Some(busy) = reloading.get(ship_name) else {
        continue;
      };
      ship_actions.retain(|action| match action {
        ShipAction::FireAction { weapon_id, .. } | ShipAction::PointDefenseAction { weapon_id, .. } => {
          !busy.contains(weapon_id)
        }
        _ => true,
      });
    }

    // The round's Launch orders become flight operations, and a ship a berth
    // operation holds still is pinned: no Thrust, no dodge, and no attacks
    // (High Guard p. 61), so her fire orders are set aside for the round.
    // Reactions stand: the deck is busy, the gunners are not.
    let mut flight_lines = flight::begin_round(&mut entities, &mut rng);
    let pinned = flight::pinned_ships(&entities);
    for (ship_name, ship_actions) in &mut fire_actions {
      if pinned.contains(ship_name) {
        ship_actions.retain(|action| !matches!(action, ShipAction::FireAction { .. }));
      }
    }

    // What was done to each ship is noted on her as it happens, for the
    // round summary; last round's notes go first. Craft aboard too, so one
    // that launches does not bring in what happened before she landed.
    for ship in entities.ships.values_mut() {
      ship.taken.clear();
      for craft in &mut ship.embarked {
        craft.taken.clear();
      }
    }

    // Take a snapshot of all the ships.  We'll use this for attackers while
    // damage goes directly onto the "official" ships.  But it means if they are damaged
    // or destroyed they still get to take their actions.
    let ship_snapshot: BTreeMap<String, Ship> = entities.ship_deep_copy();

    // First emit the leadership-action effects so the FE knows the +1
    // assignments before any sensor/fire results land.
    let mut effects = leadership_effects;
    effects.append(&mut flight_lines);

    // A ship still running dark as the round runs loses its locks, before any
    // shot could use them. Not when the switch was thrown: a crew that turned
    // their sensors off and back on before the round lose nothing.
    effects.append(&mut entities.drop_locks_of_dark_ships());

    // First process the targeting/comms sensor actions (SensorLock,
    // BreakSensorLock, JamComms). These feed into fire to-hit modifiers and
    // leadership bonuses, so they must run pre-fire.
    effects.append(&mut entities.sensor_actions(&sensor_actions, &boost_map, &mut rng));

    // 1. This method will make a clone of all ships to use as attacker while impacting damage on the primary copy of ships.  This way ships still get ot attack
    // even when damaged.  This gives us a "simultaneous" attack semantics.
    // 2. Add all new missiles into the entities structure.
    // 3. Then update all the entities.  Note this means ship movement is after combat so a ship with degraded maneuver might not move as much as expected.
    // Its not clear to me if this is the right order - or should they move then take damage - but we'll do it this way for now.
    // 3. Return a set of effects
    effects.append(&mut entities.fire_actions(
      &fire_actions,
      &point_defense_actions,
      &reloading,
      &ship_snapshot,
      &boost_map,
      &mut rng,
    ));

    // Now process JamMissiles. This runs AFTER fire_actions so the jam can
    // target missiles launched in this same round (close-range engagements
    // where the missile would otherwise impact in update_all without ever
    // having been visible to a pre-fire jam check). Long-range missiles still
    // get jam checks on subsequent rounds because they sit in self.missiles
    // until they reach their target.
    effects.append(&mut entities.sensor_actions(&jam_missile_actions, &boost_map, &mut rng));

    // Broad Spectrum EW jams for any ship whose operator did not: the program
    // takes the same action, without the sensop and without their skill, and
    // a salvo can only be jammed once (High Guard p. 74).
    let jammed_by_hand: std::collections::HashSet<String> = jam_missile_actions
      .iter()
      .filter(|(_, actions)| !actions.is_empty())
      .map(|(ship_name, _)| ship_name.clone())
      .collect();
    effects.append(&mut entities.broad_spectrum_pass(&jammed_by_hand, &mut rng));

    // Reloads land after fire, so a mount a spare gunner reloads both fires
    // and is refilled this round; and before movement.
    effects.append(&mut reload_lines);
    for (ship_name, reloads) in &reloads {
      if let Some(ship) = entities.ships.get_mut(ship_name) {
        effects.append(&mut reload::apply(ship, reloads));
      }
    }

    // 4. Update all entities (ships, planets, missiles) and gather in their effects.
    effects.append(&mut entities.update_all(&ship_snapshot, &boost_map, &mut rng));

    // Flight operations resolve after movement: craft due out take the plot
    // (to act from next round), Land orders are checked where the ships now
    // are, and a craft that has had a round aboard is rearmed. Before the
    // engineers, so a carrier that jumps this round takes aboard what landed
    // and leaves behind what launched.
    effects.append(&mut flight::end_round(&mut entities, &ship_snapshot, &mut rng));

    // Jumps are now resolved as part of `engineer_actions` below (Jump is an
    // engineer-class action) — no separate phase here.

    // Decided we don't want to reset this - default should be to keep the same actions.
    // 6. Reset all ship agility setting as the round is over.
    /* for ship in entities.ships.values() {
      ship.reset_pilot_actions();
    }
    */

    // Reset temporary bonuses (from engineer overload actions) at end of turn.
    // Must run BEFORE engineer_actions so the new bonuses applied this turn
    // survive into the next turn.
    for ship in entities.ships.values_mut() {
      ship.reset_temporary_bonuses();
    }

    // Evaluate queued engineer actions at end-of-turn. Effects ride the
    // existing Effects channel.
    effects.append(&mut entities.engineer_actions(&engineer_actions, &boost_map, &mut rng));

    // The round's damage, power switching and overloads running out can leave
    // a standing dodge more thrust than the drive now gives: cut it to fit, so
    // next round's orders start from the drive she really has.
    for ship in entities.ships.values_mut() {
      ship.fit_pilot_reserve();
    }

    // The frozen watch comes out of the berths for next round.
    effects.append(&mut entities.revive_watch_pass(&revives));

    // Detection runs last, after movement and after any ship has jumped out.
    // The trigger for losing a stealthed ship is the range opening, which needs
    // both the start-of-round positions in `ship_snapshot` and the end-of-round
    // ones; running here also means a player sees a new contact before queueing
    // the orders that would use it.
    let fired: HashSet<String> = fire_actions
      .iter()
      .filter(|(_, actions)| actions.iter().any(|a| matches!(a, ShipAction::FireAction { .. })))
      .map(|(ship_name, _)| ship_name.clone())
      .collect();
    effects.append(&mut entities.detection_pass(&ship_snapshot, &fired, &boost_map, &mut rng));

    // Hand-offs run immediately after, so a contact acquired this round is
    // shared this round. Automatic in RAW — no check, no action, only Bandwidth.
    effects.append(&mut entities.sensor_handoff_pass());

    // Jamming lasts the round it was made in.
    entities.clear_comms_jamming();

    // A disabled bridge station is out for the round it was hit in and the
    // next, so this runs after everything that checks one.
    entities.tick_bridge_stations();

    entities.reset_actions();

    // Colour the round's results. The roster comes from the start-of-round
    // snapshot rather than the live ships, so a ship that was destroyed this
    // round still reports in its own team's colour -- which is exactly the
    // line a referee reads afterwards. A ship gone before the round began can
    // still be in it, by the missiles she left in flight.
    let launchers = entities.launchers.iter().map(|(name, launcher)| (name, launcher.team));
    let teams: HashMap<String, Option<Team>> = launchers
      .chain(ship_snapshot.iter().map(|(name, ship)| (name, ship.team)))
      .map(|(name, team)| (name.clone(), team))
      .collect();
    for effect in &mut effects {
      effect.colour_from(&teams);
    }

    let summary = if summarise {
      summary::round_summary(&ship_snapshot, &entities)
    } else {
      RoundSummary::default()
    };
    entities.round = entities.round.saturating_add(1);
    Ok((effects, summary))
  }

  /// Plot the course the pilot asks for, for her to look at before
  /// assigning it (see [`crate::helm`]).
  ///
  /// # Errors
  /// If the ship or target does not exist, or the order needs a target and has none.
  /// Also returns an error if the player is not in a game, or if the game's
  /// lock is broken.
  pub fn plot_course(&self, msg: &PlotCourseMsg) -> Result<CourseMsg, String> {
    info!("(/plot_course) {:?}", msg);
    let entities = self.entities()?;
    crate::helm::plot(&entities, msg)
  }

  #[must_use]
  pub fn get_email(&self) -> Option<String> {
    self.authenticator.get_email()
  }

  /// The scenario this player is in and the session key that identifies them
  /// in it, when they have both.
  #[must_use]
  pub fn server_and_session(&self) -> Option<(String, String)> {
    let server_id = self.server.as_ref()?.get_id().to_string();
    Some((server_id, self.get_session_key()?))
  }

  #[must_use]
  pub fn get_roles(&self) -> (Vec<Role>, Option<String>) {
    (self.roles.clone(), self.ship.clone())
  }

  pub fn set_role(&mut self, msg: &ChangeRole) -> String {
    self.roles.clone_from(&msg.roles);
    self.ship.clone_from(&msg.ship);
    self.ships.clone_from(&msg.ships);
    "Role set".to_string()
  }

  /// Whether this connection crews anything. One that does not, and is not
  /// merely watching, is the referee.
  #[must_use]
  pub fn holds_ships(&self) -> bool {
    self.ship.is_some() || !self.ships.is_empty()
  }
}

fn get_rng(test_mode: bool) -> SmallRng {
  if test_mode {
    info!("(lib.get_rng) Server in TEST mode for random numbers (constant seed of 0).");
    // Use 0 to seed all test case random number generators.
    SmallRng::seed_from_u64(0)
  } else {
    debug!("(lib.get_rng) Server in standard mode for random numbers.");
    SmallRng::from_entropy()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::authentication::MockAuthenticator;
  use crate::payloads::LoginMsg;
  use std::sync::Arc;

  #[test_log::test(tokio::test)]
  async fn test_login() {
    let mock_auth = MockAuthenticator::new("http://web.test.com");
    let authenticator = Box::new(mock_auth) as Box<dyn Authenticator>;

    let mut server = PlayerManager::new(None, authenticator, false);

    // Try a login
    let login_msg = LoginMsg {
      code: MockAuthenticator::mock_valid_code(),
    };

    let session_keys = Arc::new(Mutex::new(HashMap::new()));
    let auth_response = server
      .login(login_msg, &session_keys)
      .await
      .expect("Login should succeed with valid email");

    assert_eq!(auth_response.email, "test@example.com");

    // No connection established in this test, so there should be no session keys.
    assert_eq!(session_keys.lock().unwrap().len(), 0);
  }

  /// A round is played even when a queued order names a weapon its ship
  /// doesn't have.
  #[tokio::test]
  async fn a_round_ignores_orders_for_missing_weapons() {
    crate::ship::config_test_ship_templates().await;
    let mut entities = Entities::new();
    let design = Arc::new(crate::ship::ShipDesignTemplate::default());
    let at = crate::entity::Vec3::new(0.0, 0.0, 0.0);
    for name in ["Shooter", "Target"] {
      entities.add_ship(name.to_string(), at, at, &design, None, None);
    }
    entities.actions = vec![(
      "Shooter".to_string(),
      vec![
        ShipAction::FireAction {
          weapon_id: design.weapons.len(),
          target: "Target".to_string(),
          called_shot_system: None,
          firing_kind: None,
          salvo_size: None,
          fire_control_dm: 0,
          computer_fired: false,
        },
        ShipAction::PointDefenseAction {
          weapon_id: design.weapons.len(),
          protecting: None,
        },
      ],
    )];
    let round = entities.round;
    let server = Arc::new(Server::from_scenario("game", &entities));
    let player = PlayerManager::new(Some(server), Box::new(MockAuthenticator::new("http://localhost")), true);
    player.update().unwrap();
    assert_eq!(player.clone_entities().unwrap().round, round + 1);
  }

  /// Checks that the methods a client's requests reach all give the same error.
  fn assert_every_request_fails(player: &PlayerManager, expected: &str) {
    use serde_json::{from_value, json};
    let ship = || json!({"ship_name": "Ship"});
    let plan = json!({"name": "Ship", "plan": [[[0, 0, 0], 100]]});
    let planet = json!({
      "name": "World", "position": [0, 0, 0], "color": "blue", "primary": null, "radius": 6.4e6, "mass": 6e24
    });
    let new_ship = json!({"name": "Ship", "position": [0, 0, 0], "velocity": [0, 0, 0], "design": "Buccaneer"});
    let squadron = SetSquadron {
      ships: vec!["Ship".to_string()],
      squadron: None,
    };
    let captain = CaptainActionMsg {
      ship_name: "Ship".to_string(),
    };
    let rename_squadron = RenameSquadron {
      team: None,
      from: "Old".to_string(),
      to: "New".to_string(),
    };
    let software = SetSoftwareRunning {
      ship_name: "Ship".to_string(),
      software: crate::software::Software::new(crate::software::SoftwareKind::Evade, 1),
      running: true,
    };
    let controller = SetShipController {
      ship_name: "Ship".to_string(),
      controller: crate::ship::Controller::Ai,
    };
    let rename = RenameEntityMsg {
      current: "Ship".to_string(),
      new_name: "Other".to_string(),
    };
    let course = PlotCourseMsg {
      ship: "Ship".to_string(),
      target: None,
      grav_comp_off: false,
      order: crate::payloads::CourseOrder::Stop,
    };
    let results = [
      ("reset", player.reset().err()),
      ("clone_entities", player.clone_entities().err()),
      ("get_entities", player.get_entities().err()),
      ("add_ship", player.add_ship(from_value(new_ship).unwrap()).err()),
      ("add_planet", player.add_planet(from_value(planet).unwrap()).err()),
      ("remove", player.remove(&"Ship".to_string()).err()),
      ("set_plan", player.set_plan(&from_value(plan).unwrap()).err()),
      ("release_reserve", player.release_reserve("Ship").err()),
      ("set_opening_view", player.set_opening_view(None).err()),
      (
        "set_pilot_actions",
        player.set_pilot_actions(&from_value(ship()).unwrap()).err(),
      ),
      ("set_ship_team", player.set_ship_team(&from_value(ship()).unwrap()).err()),
      ("set_squadron", player.set_squadron(&squadron).err()),
      ("rename_squadron", player.rename_squadron(&rename_squadron).err()),
      (
        "set_ship_emissions",
        player.set_ship_emissions(&from_value(ship()).unwrap()).err(),
      ),
      ("set_software_running", player.set_software_running(&software).err()),
      ("set_ship_controller", player.set_ship_controller(&controller).err()),
      ("set_orders", player.set_orders(&from_value(ship()).unwrap()).err()),
      ("set_ai_report", player.set_ai_report(&from_value(ship()).unwrap()).err()),
      ("rename", player.rename(&rename).err()),
      ("plot_course", player.plot_course(&course).err()),
      ("merge_actions", player.merge_actions(vec![]).err()),
      ("captain_action", player.captain_action(&captain).err()),
      ("establish_initial_contacts", player.establish_initial_contacts().err()),
      ("update", player.update().err()),
      ("play_round", player.play_round().err()),
    ];
    for (name, error) in results {
      assert_eq!(error.as_deref(), Some(expected), "{name}");
    }
  }

  #[tokio::test]
  async fn requests_outside_a_game_are_refused() {
    crate::ship::config_test_ship_templates().await;
    let player = PlayerManager::new(None, Box::new(MockAuthenticator::new("http://localhost")), true);
    assert_every_request_fails(&player, "Join a scenario first.");
  }

  /// A panic while one request holds the world leaves later requests with an
  /// error instead of a panic of their own.
  #[tokio::test]
  async fn requests_after_a_panic_in_the_game_are_refused() {
    crate::ship::config_test_ship_templates().await;
    let server = Arc::new(Server::from_scenario("game", &Entities::new()));
    let player = PlayerManager::new(
      Some(Arc::clone(&server)),
      Box::new(MockAuthenticator::new("http://localhost")),
      true,
    );
    assert!(player.update().is_ok());

    let panicked = std::thread::spawn(move || {
      let _world = server.get_unlocked_entities().unwrap();
      panic!("break the lock");
    })
    .join();
    assert!(panicked.is_err());
    assert_every_request_fails(&player, "This game can't continue after an internal error.");
  }

  #[test]
  fn test_validate_weapons_cap() {
    let turret = Weapon::uniform(crate::ship::WeaponType::Beam, WeaponMount::Turret, 3);
    // A capital ship's worth of mounts is accepted, up to the cap...
    assert!(validate_weapons(&vec![turret.clone(); 200]).is_ok());
    assert!(validate_weapons(&vec![turret.clone(); MAX_SHIP_WEAPONS]).is_ok());
    // ...and one more is not.
    let err = validate_weapons(&vec![turret; MAX_SHIP_WEAPONS + 1]).unwrap_err();
    assert!(err.contains("more than the limit of 256"), "{err}");
  }

  /// A player in a game with nothing in it yet.
  async fn in_an_empty_game() -> PlayerManager {
    crate::ship::config_test_ship_templates().await;
    let server = Arc::new(Server::from_scenario("game", &Entities::new()));
    PlayerManager::new(Some(server), Box::new(MockAuthenticator::new("http://localhost")), true)
  }

  fn ship_with(field: &str, value: serde_json::Value) -> AddShipMsg {
    let mut ship = serde_json::json!({
      "name": "Ship", "position": [0, 0, 0], "velocity": [0, 0, 0], "design": "Buccaneer"
    });
    ship[field] = value;
    serde_json::from_value(ship).unwrap()
  }

  fn planet_with(field: &str, value: serde_json::Value) -> AddPlanetMsg {
    let mut planet = serde_json::json!({
      "name": "World", "position": [0, 0, 0], "color": "blue", "primary": null, "radius": 6.4e6, "mass": 6e24
    });
    planet[field] = value;
    serde_json::from_value(planet).unwrap()
  }

  #[tokio::test]
  async fn a_ship_past_the_limits_is_refused_and_not_added() {
    use serde_json::json;
    let player = in_an_empty_game().await;
    let battery = |count: u32| json!([{"kind": "Beam", "mount": {"Turret": 1}, "count": count}]);
    for (field, value) in [
      ("position", json!([0, 1.1e13, 0])),
      ("velocity", json!([1.1e7, 0, 0])),
      ("weapons", battery(5_001)),
    ] {
      let refused = player.add_ship(ship_with(field, value)).unwrap_err();
      assert!(refused.contains("limit"), "{field}: {refused}");
      assert!(player.clone_entities().unwrap().ships.is_empty(), "{field}");
    }
    for (field, value) in [
      ("position", json!([0, 1e13, 0])),
      ("velocity", json!([1e7, 0, 0])),
      ("weapons", battery(5_000)),
    ] {
      assert!(player.add_ship(ship_with(field, value)).is_ok(), "{field}");
    }
  }

  #[tokio::test]
  async fn a_planet_past_the_limits_is_refused_and_not_added() {
    use serde_json::json;
    let player = in_an_empty_game().await;
    for (field, value) in [
      ("position", json!([0, 1.1e13, 0])),
      ("radius", json!(2.1e12)),
      ("radius", json!(0)),
      ("radius", json!("NaN")),
      ("mass", json!(1.1e33)),
      ("mass", json!(-1)),
    ] {
      let name = format!("{field} {value}");
      assert!(player.add_planet(planet_with(field, value)).is_err(), "{name}");
      assert!(player.clone_entities().unwrap().planets.is_empty(), "{name}");
    }
  }

  #[tokio::test]
  async fn a_full_game_takes_no_more_planets_but_lets_them_be_changed() {
    use serde_json::json;
    let player = in_an_empty_game().await;
    for number in 0..MAX_PLANETS {
      let planet = planet_with("name", json!(format!("World {number}")));
      assert!(player.add_planet(planet).is_ok(), "{number}");
    }
    assert!(player.add_planet(planet_with("name", json!("One more"))).is_err());
    assert!(player.add_planet(planet_with("name", json!("World 0"))).is_ok());
    assert_eq!(player.clone_entities().unwrap().planets.len(), MAX_PLANETS);
  }

  #[tokio::test]
  async fn a_flight_plan_can_have_only_so_many_operations() {
    use serde_json::json;
    let player = in_an_empty_game().await;
    player.add_ship(ship_with("name", json!("Ship"))).unwrap();
    let plan = |count: usize| {
      serde_json::from_value(json!({"name": "Ship", "plan": vec![json!([[1.0, 0.0, 0.0], 1]); count]})).unwrap()
    };
    assert!(player.set_plan(&plan(MAX_PLAN_OPERATIONS + 1)).is_err());
    assert!(player.set_plan(&plan(MAX_PLAN_OPERATIONS)).is_ok());
  }

  #[tokio::test]
  async fn too_many_orders_are_refused_and_none_added() {
    let player = in_an_empty_game().await;
    let orders = |count| vec![("Ship".to_string(), vec![ShipAction::JamMissiles { operator: 0 }; count])];
    let limit = crate::limits::MAX_SHIP_ACTIONS;
    assert!(player.merge_actions(orders(limit + 1)).is_err());
    assert_eq!(player.clone_entities().unwrap().actions, vec![]);
    assert!(player.merge_actions(orders(limit)).is_ok());
    assert_ne!(player.clone_entities().unwrap().actions, vec![]);
  }
}
