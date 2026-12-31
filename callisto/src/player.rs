// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used)]

use std::collections::HashMap;
use std::result::Result;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::authentication::Authenticator;
use crate::disguise::{Disguises, Viewer};
use crate::entity::Entities;
use crate::payloads::{AuthResponse, ChangeRole, LoginMsg, Role};
use crate::server::Server;
use crate::{debug, info, warn};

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

  /// Whether this player may reset the game: they hold the General role and no
  /// ship.
  ///
  /// # Returns
  /// `true` if they may.
  #[must_use]
  pub fn may_reset(&self) -> bool {
    self.roles.contains(&Role::General) && !self.holds_ships()
  }

  /// Who this connection sees the game as, for what disguised ships look like
  /// to it: the referee, or whoever crews the ships it holds.
  ///
  /// # Arguments
  /// * `look` - What to do with the answer, which borrows from this player.
  ///
  /// # Returns
  /// What `look` returns.
  pub fn as_viewer<T>(&self, look: impl FnOnce(Viewer) -> T) -> T {
    if !self.service && crate::payloads::is_referee(&self.roles, self.holds_ships()) {
      return look(Viewer::Referee);
    }
    let ships: Vec<&str> = self.ship.iter().chain(&self.ships).map(String::as_str).collect();
    look(Viewer::Crew(&ships))
  }

  /// The disguises that hold against this player in the game they are in.
  ///
  /// # Returns
  /// The disguises, or `None` if there is nothing to keep from them, or they
  /// are in no game that can be read.
  #[must_use]
  pub fn disguises(&self) -> Option<Disguises> {
    let world = self.entities().ok()?;
    self.as_viewer(|viewer| world.disguises_against(viewer))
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
  use crate::authentication::MockAuthenticator;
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

  #[test]
  fn a_player_outside_a_game_has_no_world() {
    let player = PlayerManager::new(None, Box::new(MockAuthenticator::new("http://localhost")));
    assert_eq!(player.server().err().as_deref(), Some("Join a scenario first."));
    assert_eq!(player.entities().err().as_deref(), Some("Join a scenario first."));
  }

  /// Only a player with the General role and no ship may reset the game.
  #[test]
  fn only_the_gm_may_reset() {
    let mut player = PlayerManager::new(None, Box::new(MockAuthenticator::new("http://localhost")));
    assert!(player.may_reset());
    player.set_role_ship(vec![Role::General], Some("Ship".to_string()));
    assert!(!player.may_reset());
    player.set_role_ship(vec![Role::Pilot], None);
    assert!(!player.may_reset());
  }
}
