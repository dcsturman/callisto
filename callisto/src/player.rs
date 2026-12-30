// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used, clippy::wildcard_enum_match_arm, clippy::clone_on_ref_ptr)]

use std::collections::HashMap;
use std::result::Result;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::authentication::Authenticator;
use crate::entity::{Entities, Entity};
use crate::limits::{
  check_mounts, check_value, check_vector, MAX_DISTANCE, MAX_PLANETS, MAX_PLANET_MASS, MAX_PLANET_RADIUS, MAX_SPEED,
};
use crate::payloads::{
  AddPlanetMsg, AddShipMsg, AuthResponse, ChangeRole, LoginMsg, RemoveEntityMsg, RenameEntityMsg, RenameSquadron, Role,
  SetAiReport, SetOrders, SetShipController, SetShipTeam, SetSquadron, ShipDesignTemplateMsg,
};
use crate::server::Server;
use crate::ship::{get_ship_templates_snapshot, spinal_problems, PowerSystem, ShipDesignTemplate, Weapon, WeaponMount};
use crate::{debug, info, warn};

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
  // Logged in as a service (the AI) rather than a person.
  service: bool,
}

impl PlayerManager {
  /// Create a new player manager.
  #[must_use]
  pub fn new(server: Option<Arc<Server>>, authenticator: Box<dyn Authenticator>) -> Self {
    PlayerManager {
      server,
      authenticator,
      roles: vec![Role::General],
      ship: None,
      ships: vec![],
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
  pub(crate) fn server(&self) -> Result<&Server, String> {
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
  pub(crate) fn entities(&self) -> Result<MutexGuard<'_, Entities>, String> {
    self.server()?.world()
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

#[cfg(test)]
mod tests {
  use super::*;
  use crate::action::ShipAction;
  use crate::authentication::MockAuthenticator;
  use crate::limits::MAX_PLAN_OPERATIONS;
  use crate::payloads::{CaptainActionMsg, LoginMsg, PlotCourseMsg, SetSoftwareRunning};
  use std::sync::Arc;

  #[test_log::test(tokio::test)]
  async fn test_login() {
    let mock_auth = MockAuthenticator::new("http://web.test.com");
    let authenticator = Box::new(mock_auth) as Box<dyn Authenticator>;

    let mut server = PlayerManager::new(None, authenticator);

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
    let player = PlayerManager::new(Some(server), Box::new(MockAuthenticator::new("http://localhost")));
    player.server().and_then(Server::update).unwrap();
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
      (
        "set_plan",
        player
          .entities()
          .and_then(|mut world| world.set_plan(&from_value(plan).unwrap()))
          .err(),
      ),
      ("release_reserve", player.release_reserve("Ship").err()),
      ("set_opening_view", player.set_opening_view(None).err()),
      (
        "set_pilot_actions",
        player
          .entities()
          .and_then(|mut world| world.set_pilot_actions(&from_value(ship()).unwrap()))
          .err(),
      ),
      ("set_ship_team", player.set_ship_team(&from_value(ship()).unwrap()).err()),
      ("set_squadron", player.set_squadron(&squadron).err()),
      ("rename_squadron", player.rename_squadron(&rename_squadron).err()),
      (
        "set_ship_emissions",
        player
          .entities()
          .and_then(|mut world| world.set_ship_emissions(&from_value(ship()).unwrap()))
          .err(),
      ),
      (
        "set_software_running",
        player
          .entities()
          .and_then(|mut world| world.set_software_running(&software))
          .err(),
      ),
      ("set_ship_controller", player.set_ship_controller(&controller).err()),
      ("set_orders", player.set_orders(&from_value(ship()).unwrap()).err()),
      ("set_ai_report", player.set_ai_report(&from_value(ship()).unwrap()).err()),
      ("rename", player.rename(&rename).err()),
      (
        "plot_course",
        player.entities().and_then(|world| crate::helm::plot(&world, &course)).err(),
      ),
      (
        "merge_actions",
        player.entities().and_then(|mut world| world.merge_actions(vec![])).err(),
      ),
      (
        "captain_action",
        player.server().and_then(|server| server.captain_action(&captain)).err(),
      ),
      ("establish_initial_contacts", player.establish_initial_contacts().err()),
      ("update", player.server().and_then(Server::update).err()),
      ("play_round", player.server().and_then(Server::play_round).err()),
    ];
    for (name, error) in results {
      assert_eq!(error.as_deref(), Some(expected), "{name}");
    }
  }

  #[tokio::test]
  async fn requests_outside_a_game_are_refused() {
    crate::ship::config_test_ship_templates().await;
    let player = PlayerManager::new(None, Box::new(MockAuthenticator::new("http://localhost")));
    assert_every_request_fails(&player, "Join a scenario first.");
  }

  /// A panic while one request holds the world leaves later requests with an
  /// error instead of a panic of their own.
  #[tokio::test]
  async fn requests_after_a_panic_in_the_game_are_refused() {
    crate::ship::config_test_ship_templates().await;
    let server = Arc::new(Server::from_scenario("game", &Entities::new()));
    let player = PlayerManager::new(Some(Arc::clone(&server)), Box::new(MockAuthenticator::new("http://localhost")));
    assert!(player.server().and_then(Server::update).is_ok());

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
    PlayerManager::new(Some(server), Box::new(MockAuthenticator::new("http://localhost")))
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
    assert!(player
      .entities()
      .and_then(|mut world| world.set_plan(&plan(MAX_PLAN_OPERATIONS + 1)))
      .is_err());
    assert!(player
      .entities()
      .and_then(|mut world| world.set_plan(&plan(MAX_PLAN_OPERATIONS)))
      .is_ok());
  }

  #[tokio::test]
  async fn too_many_orders_are_refused_and_none_added() {
    let player = in_an_empty_game().await;
    let orders = |count| vec![("Ship".to_string(), vec![ShipAction::JamMissiles { operator: 0 }; count])];
    let limit = crate::limits::MAX_SHIP_ACTIONS;
    assert!(player
      .entities()
      .and_then(|mut world| world.merge_actions(orders(limit + 1)))
      .is_err());
    assert_eq!(player.clone_entities().unwrap().actions, vec![]);
    assert!(player
      .entities()
      .and_then(|mut world| world.merge_actions(orders(limit)))
      .is_ok());
    assert_ne!(player.clone_entities().unwrap().actions, vec![]);
  }
}
