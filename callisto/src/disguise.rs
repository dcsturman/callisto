//! Holographic hulls: a ship seen as another ship (house rule, see `FAQ.md`).
//!
//! While her hologram runs, a ship shows everyone outside her own side the name
//! and class her crew picked. The game itself always works with the real ship.
//! The disguise is put on as messages leave the server and taken off the names
//! in requests as they arrive, so that the browser of a player on another side,
//! and an AI crew there, is not told who she really is. A person who has joined
//! and not taken a station yet counts as the referee, and is sent the real ship.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_with::serde_as;
use ts_rs::TS;

use crate::entity::{Entities, Entity};
use crate::payloads::{EffectMsg, EffectsMsg, RequestMsg, ResponseMsg, RoundSummary, SetDisguise, ShipRef};
use crate::ship::{Ship, ShipDesignTemplate, Team, TemplateNameOnly};

/// The longest name a disguise may have, in characters.
pub const MAX_DISGUISE_NAME: usize = 60;

/// Fields whose text is left as it is. Some are never a ship's name, such as
/// those of designs and kinds, which a ship may share her name with. The others
/// are what people and AI crews wrote for themselves, such as orders and the
/// names of squadrons: orders to look for the Executor must not be changed to
/// say which ship she is.
const LEFT_ALONE: [&str; 30] = [
  "orders",
  "fleet_orders",
  "squadron_orders",
  "ai_report",
  "report",
  "squadron",
  // A squadron's old and new names, in a request to rename it.
  "from",
  "to",
  "offline",
  "design",
  "metadata",
  "filename",
  "team",
  "roles",
  "display_name",
  "controller",
  "goal",
  "kind",
  "category",
  "warhead",
  "weapon",
  "weapons",
  "system",
  "called_shot_system",
  "firing_kind",
  "last_repair_component",
  "current_sensors",
  "software",
  "software_running",
  "visual_effects",
];

/// The parts of the world listed by ship name.
const KEYED_BY_NAME: [&str; 4] = ["gravity", "next_turn", "collisions", "jump_speed"];

/// What a ship's holographic hull makes her look like.
#[serde_as]
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct Disguise {
  /// The name she shows.
  pub name: String,
  /// The class she shows.
  #[serde_as(as = "TemplateNameOnly")]
  #[ts(as = "String")]
  pub design: Arc<ShipDesignTemplate>,
}

/// The disguise of a ship that has left play while wearing it. Her missiles and
/// the round's results still name her.
#[derive(Debug, Clone)]
pub struct FormerDisguise {
  facade: Facade,
  team: Option<Team>,
}

/// Who is looking: what decides which disguises they see through.
#[derive(Debug, Clone, Copy)]
pub enum Viewer<'a> {
  /// The referee, who sees every ship as she is.
  Referee,
  /// Someone answering for these ships, or for none, who sees through the
  /// disguises of their own side only.
  Crew(&'a [&'a str]),
}

/// A ship as one viewer sees her: her disguise, and what her results would call
/// the hologram.
#[derive(Debug, Clone)]
struct Facade {
  disguise: Disguise,
  /// The name of the fitting that gives her away in a result about it.
  hologram: Option<String>,
}

impl Facade {
  /// How a ship looks to those outside her side.
  ///
  /// # Arguments
  /// * `ship` - The ship.
  ///
  /// # Returns
  /// Her facade, or `None` if no disguise is showing.
  fn of(ship: &Ship) -> Option<Self> {
    Some(Facade {
      disguise: ship.disguise_showing()?.clone(),
      hologram: ship.hologram().map(|(_, feature)| feature.name.clone()),
    })
  }
}

/// The ships a viewer answers for, and the teams those are on.
#[derive(Debug, Clone)]
struct Side {
  ships: BTreeSet<String>,
  teams: Vec<Team>,
}

impl Side {
  /// Whether a ship is on this side.
  ///
  /// # Arguments
  /// * `name` - Her real name.
  /// * `team` - Her team.
  ///
  /// # Returns
  /// `true` if the viewer crews her or a ship of her team.
  fn has(&self, name: &str, team: Option<Team>) -> bool {
    self.ships.contains(name) || team.is_some_and(|team| self.teams.contains(&team))
  }
}

/// The disguises that hold against one viewer.
#[derive(Debug, Clone)]
pub struct Disguises {
  /// The viewer's own side.
  side: Side,
  /// The disguised ships, by their real names.
  facades: BTreeMap<String, Facade>,
  /// The ships whose crew has picked a disguise this viewer must not learn of,
  /// whether or not it is showing.
  secret: BTreeSet<String>,
  /// Real names to the ones shown.
  outward: Names,
  /// The names shown to the real ones.
  inward: Names,
}

/// Names to replace wherever they appear in a text.
#[derive(Debug, Clone, Default)]
struct Names {
  /// Each name and its replacement, the longest name first. Holds the names
  /// that stay as they are too, so that "Beowulf II" is never read as "Beowulf".
  pairs: Vec<(String, String)>,
}

impl Names {
  /// Prepares a set of names to be replaced.
  ///
  /// # Arguments
  /// * `replaced` - Each name to replace, with its replacement.
  /// * `kept` - Other names in the game, which stay as they are.
  ///
  /// # Returns
  /// The names, ready to use.
  fn new(replaced: impl Iterator<Item = (String, String)>, kept: impl Iterator<Item = String>) -> Self {
    let mut pairs: BTreeMap<String, String> = kept.map(|name| (name.clone(), name)).collect();
    pairs.extend(replaced);
    let mut pairs: Vec<_> = pairs.into_iter().filter(|(from, _)| !from.is_empty()).collect();
    pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    Names { pairs }
  }

  /// Replaces every name in a text, where it stands as a word of its own.
  ///
  /// # Arguments
  /// * `text` - A name, a missile's name or a sentence.
  ///
  /// # Returns
  /// The text with the names replaced.
  fn apply(&self, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut in_word = false;
    while let Some(next) = rest.chars().next() {
      let found = if in_word {
        None
      } else {
        self.pairs.iter().find_map(|(from, to)| {
          let after = rest.strip_prefix(from.as_str())?;
          (!after.starts_with(char::is_alphanumeric)).then_some((to, after))
        })
      };
      if let Some((to, after)) = found {
        out.push_str(to);
        rest = after;
      } else {
        out.push(next);
        in_word = next.is_alphanumeric();
        rest = rest.strip_prefix(next).unwrap_or_default();
      }
    }
    out
  }

  /// Replaces the names all through a message.
  ///
  /// # Arguments
  /// * `value` - The message, or part of it. Changed in place.
  /// * `field` - The name of the field it is in.
  fn apply_all(&self, value: &mut Value, field: &str) {
    if LEFT_ALONE.contains(&field) {
      return;
    }
    match value {
      Value::String(text) => *text = self.apply(text),
      Value::Array(items) => {
        for item in items {
          self.apply_all(item, field);
        }
      }
      Value::Object(map) => {
        for (key, item) in map.iter_mut() {
          self.apply_all(item, key);
        }
        if KEYED_BY_NAME.contains(&field) {
          *map = std::mem::take(map)
            .into_iter()
            .map(|(key, item)| (self.apply(&key), item))
            .collect();
        }
      }
      Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
  }
}

impl Entities {
  /// Every ship in play, with the craft aboard each.
  ///
  /// # Returns
  /// The ships, each followed by the craft in her berths.
  fn ships_and_craft(&self) -> impl Iterator<Item = &Ship> {
    self.ships.values().flat_map(|ship| std::iter::once(ship).chain(&ship.embarked))
  }

  /// Whether a name is taken by anything in the game, including the names that
  /// disguised ships show.
  ///
  /// # Arguments
  /// * `name` - The name to look for.
  /// * `except` - A ship to leave out, along with her disguise.
  ///
  /// # Returns
  /// `true` if something other than `except` has the name.
  pub(crate) fn name_in_use(&self, name: &str, except: Option<&str>) -> bool {
    let others = |real: &str| Some(real) != except;
    self.planets.contains_key(name)
      || self.missiles.contains_key(name)
      || self.ships_and_craft().chain(&self.reserves).any(|ship| {
        others(ship.get_name())
          && (ship.get_name() == name || ship.disguise.as_ref().is_some_and(|disguise| disguise.name == name))
      })
      || self
        .former_disguises
        .iter()
        .any(|(real, former)| others(real) && former.facade.disguise.name == name)
  }

  /// Whether some ship's crew has picked this name for their disguise.
  ///
  /// # Arguments
  /// * `name` - The name.
  ///
  /// # Returns
  /// `true` if it is taken in this way.
  pub(crate) fn disguise_named(&self, name: &str) -> bool {
    self
      .ships_and_craft()
      .chain(&self.reserves)
      .filter_map(|ship| ship.disguise.as_ref())
      .chain(self.former_disguises.values().map(|former| &former.facade.disguise))
      .any(|disguise| disguise.name == name)
  }

  /// Picks what a ship's holographic hull makes her look like, or clears it.
  /// It shows at once if the hologram is running, and otherwise when it next is.
  ///
  /// # Arguments
  /// * `request` - The ship, and her disguise or none.
  /// * `design` - The class the disguise names, if there is one of that name.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if there is no such ship in play, she has no holographic
  /// hull, there is no such class, or the name is empty, too long or taken.
  pub fn set_disguise(
    &mut self, request: &SetDisguise, design: Option<Arc<ShipDesignTemplate>>,
  ) -> Result<String, String> {
    let ship_name = request.ship_name.as_str();
    let missing = || format!("Unable to find ship {ship_name} to disguise.");
    let ship = self.ships.get(ship_name).ok_or_else(missing)?;
    if ship.hologram().is_none() {
      return Err(format!("{ship_name} has no holographic hull."));
    }
    let disguise = match &request.disguise {
      None => None,
      Some(wanted) => {
        let name = wanted.name.trim();
        if name.is_empty() {
          return Err("A disguise needs a name.".to_string());
        }
        if name.chars().count() > MAX_DISGUISE_NAME {
          return Err(format!(
            "A disguise's name can't be longer than {MAX_DISGUISE_NAME} characters."
          ));
        }
        if self.name_in_use(name, Some(ship_name)) {
          return Err(format!("Name '{name}' is already in use."));
        }
        let design = design.ok_or_else(|| format!("Could not find design {}.", wanted.design))?;
        Some(Disguise {
          name: name.to_string(),
          design,
        })
      }
    };
    self.ships.get_mut(ship_name).ok_or_else(missing)?.disguise = disguise;
    Ok("Set disguise executed".to_string())
  }

  /// Notes the disguises showing now, before ships may leave play. Taken while
  /// they are whole: a ship's hologram often fails in the same round as she is
  /// destroyed, and her last appearance is what the others knew her by.
  pub(crate) fn note_disguises(&mut self) {
    let showing: Vec<(String, FormerDisguise)> = self
      .ships_and_craft()
      .filter_map(|ship| {
        let former = FormerDisguise {
          facade: Facade::of(ship)?,
          team: ship.team,
        };
        Some((ship.get_name().to_string(), former))
      })
      .collect();
    self.former_disguises.extend(showing);
  }

  /// Drops what [`Self::note_disguises`] noted of the ships still in play, and
  /// so keeps only the disguises of those that have left.
  pub(crate) fn forget_disguises_in_play(&mut self) {
    if self.former_disguises.is_empty() {
      return;
    }
    let mut former = std::mem::take(&mut self.former_disguises);
    for ship in self.ships_and_craft() {
      former.remove(ship.get_name());
    }
    self.former_disguises = former;
  }

  /// Finds a disguise whose name another ship, planet or disguise also has.
  ///
  /// # Returns
  /// The name, or `None` if every one is different.
  pub(crate) fn clashing_disguise(&self) -> Option<&str> {
    self.ships_and_craft().chain(&self.reserves).find_map(|ship| {
      let name = ship.disguise.as_ref()?.name.as_str();
      self.name_in_use(name, Some(ship.get_name())).then_some(name)
    })
  }

  /// Whether any ship has a disguise, showing or not, or had one as she left.
  ///
  /// # Returns
  /// `true` if one does.
  #[must_use]
  pub fn has_disguises(&self) -> bool {
    !self.former_disguises.is_empty() || self.ships_and_craft().any(|ship| ship.disguise.is_some())
  }

  /// Works out which disguises hold against a viewer.
  ///
  /// # Arguments
  /// * `viewer` - Who is looking.
  ///
  /// # Returns
  /// The disguises, or `None` if there is nothing to keep from them, which is
  /// nearly always.
  #[must_use]
  pub fn disguises_against(&self, viewer: Viewer) -> Option<Disguises> {
    let Viewer::Crew(own) = viewer else {
      return None;
    };
    if !self.has_disguises() {
      return None;
    }
    let teams: Vec<Team> = self
      .ships_and_craft()
      .filter(|ship| own.contains(&ship.get_name()))
      .filter_map(|ship| ship.team)
      .collect();
    let side = Side {
      ships: own.iter().map(ToString::to_string).collect(),
      teams,
    };

    let secret: BTreeSet<String> = self
      .ships_and_craft()
      .filter(|ship| ship.disguise.is_some() && !side.has(ship.get_name(), ship.team))
      .map(|ship| ship.get_name().to_string())
      .collect();
    let mut facades: BTreeMap<String, Facade> = self
      .former_disguises
      .iter()
      .filter(|(name, former)| !side.has(name, former.team))
      .map(|(name, former)| (name.clone(), former.facade.clone()))
      .collect();
    facades.extend(
      self
        .ships_and_craft()
        .filter(|ship| secret.contains(ship.get_name()))
        .filter_map(|ship| Some((ship.get_name().to_string(), Facade::of(ship)?))),
    );
    if facades.is_empty() && secret.is_empty() {
      return None;
    }

    let kept = || {
      self
        .ships_and_craft()
        .map(|ship| ship.get_name().to_string())
        .chain(self.planets.keys().cloned())
    };
    let names = |inward: bool| {
      let shown = facades.iter().map(move |(real, facade)| {
        let shown = facade.disguise.name.clone();
        if inward {
          (shown, real.clone())
        } else {
          (real.clone(), shown)
        }
      });
      Names::new(shown, kept())
    };
    let (outward, inward) = (names(false), names(true));
    Some(Disguises {
      side,
      facades,
      secret,
      outward,
      inward,
    })
  }
}

impl Disguises {
  /// Puts the disguises on a message to the viewer.
  ///
  /// # Arguments
  /// * `message` - The message, with the real ships in it.
  ///
  /// # Returns
  /// The message as JSON, or `None` if it says nothing about a game's ships and
  /// can go out as it is.
  ///
  /// # Errors
  /// Returns an error if the message can't be written as JSON.
  pub fn put_on(&self, message: &ResponseMsg) -> Result<Option<Value>, serde_json::Error> {
    let mut value = match message {
      ResponseMsg::EntityResponse(world) => serde_json::to_value(ResponseMsg::EntityResponse(Box::new(
        self.world(world).map_err(serde::ser::Error::custom)?,
      )))?,
      ResponseMsg::Effects(results) => serde_json::to_value(ResponseMsg::Effects(self.results(results)))?,
      ResponseMsg::Users(_)
      | ResponseMsg::Course(_)
      | ResponseMsg::CaptainActionResult(_)
      | ResponseMsg::SimpleMsg(_)
      | ResponseMsg::Error(_) => serde_json::to_value(message)?,
      ResponseMsg::AuthResponse(_)
      | ResponseMsg::DesignTemplateResponse(_)
      | ResponseMsg::Scenarios(_)
      | ResponseMsg::ScenarioLoadErrors(_)
      | ResponseMsg::JoinedScenario(_)
      | ResponseMsg::AiCrews(_)
      | ResponseMsg::ScenarioSaved(_)
      | ResponseMsg::LogoutResponse
      | ResponseMsg::PleaseLogin
      | ResponseMsg::Pong => return Ok(None),
    };
    self.outward.apply_all(&mut value, "");
    Ok(Some(value))
  }

  /// Reads a request from the viewer, who knows the disguised ships by the
  /// names they show, as the real ships it means.
  ///
  /// # Arguments
  /// * `request` - The request as it arrived.
  ///
  /// # Returns
  /// The request with the real names in it. A request to add a ship, or one
  /// that isn't about the ships in the game, is returned as it is.
  #[must_use]
  pub fn see_past(&self, request: RequestMsg) -> RequestMsg {
    let about_ships = request.needs_game() || matches!(request, RequestMsg::SetRole(_) | RequestMsg::ReleaseReserve(_));
    if !about_ships || matches!(request, RequestMsg::AddShip(_)) {
      return request;
    }
    let Ok(mut value) = serde_json::to_value(&request) else {
      return request;
    };
    self.inward.apply_all(&mut value, "");
    serde_json::from_value(value).unwrap_or(request)
  }

  /// The world with each disguised ship swapped for the one she looks like.
  /// The ships' names are still the real ones.
  ///
  /// # Arguments
  /// * `world` - The world as it is.
  ///
  /// # Returns
  /// The world as the viewer may see it, without the disguised ships' actions,
  /// the ships held in reserve, or what other sides' orders and reports say.
  ///
  /// # Errors
  /// Returns an error if the world names something it doesn't have.
  fn world(&self, world: &Entities) -> Result<Entities, String> {
    let mut seen = world.deep_copy()?;
    seen.reserves.clear();
    seen.actions.retain(|(name, _)| !self.facades.contains_key(name));
    for ship in seen.ships.values_mut() {
      for craft in &mut ship.embarked {
        self.hide_words(craft);
        self.disguise_ship(craft);
      }
      self.hide_words(ship);
      self.disguise_ship(ship);
    }
    Ok(seen)
  }

  /// Takes out what a ship of another side carries in her own side's words,
  /// which may name the disguised ship: her orders and her AI crew's report.
  /// The name of her squadron is put as the viewer knows it.
  ///
  /// # Arguments
  /// * `ship` - The ship. Changed in place.
  fn hide_words(&self, ship: &mut Ship) {
    if self.side.has(ship.get_name(), ship.team) {
      return;
    }
    ship.orders = None;
    ship.fleet_orders = None;
    ship.squadron_orders = None;
    ship.ai_report = None;
    ship.squadron = ship.squadron.as_deref().map(|name| self.outward.apply(name));
  }

  /// Swaps a ship for the one she looks like, if she is disguised, and hides
  /// what disguise her crew has picked.
  ///
  /// # Arguments
  /// * `ship` - The ship. Changed in place.
  fn disguise_ship(&self, ship: &mut Ship) {
    if let Some(facade) = self.facades.get(ship.get_name()) {
      *ship = ship.seen_as(&facade.disguise.design);
    } else if self.secret.contains(ship.get_name()) {
      ship.disguise = None;
    }
  }

  /// A round's results as the viewer may see them, with the real names still in.
  ///
  /// # Arguments
  /// * `results` - The results as they are.
  ///
  /// # Returns
  /// The results without any line about a disguised ship's hologram, and with
  /// her hull and tonnage those of the ship she looks like.
  fn results(&self, results: &EffectsMsg) -> EffectsMsg {
    let gives_away = |effect: &EffectMsg| match effect {
      EffectMsg::Message { ship, content, .. } => self
        .facades
        .get(&ship.name)
        .and_then(|facade| facade.hologram.as_ref())
        .is_some_and(|hologram| content.contains(hologram.as_str())),
      EffectMsg::ShipImpact { .. }
      | EffectMsg::ExhaustedMissile { .. }
      | EffectMsg::ShipDestroyed { .. }
      | EffectMsg::BeamHit { .. } => false,
    };
    let design = |ship: &ShipRef| self.facades.get(&ship.name).map(|facade| &facade.disguise.design);
    // Only another side's squadron is renamed: see `hide_words`.
    let rename_squadron = |ship: &ShipRef, squadron: &mut Option<String>| {
      if !self.side.has(&ship.name, ship.team) {
        *squadron = squadron.as_deref().map(|name| self.outward.apply(name));
      }
    };
    let mut summary: RoundSummary = results.summary.clone();
    for loss in &mut summary.losses {
      rename_squadron(&loss.ship, &mut loss.squadron);
      if let Some(design) = design(&loss.ship) {
        loss.tons = design.displacement;
      }
    }
    for damaged in &mut summary.damaged {
      rename_squadron(&damaged.ship, &mut damaged.squadron);
      if let Some(design) = design(&damaged.ship) {
        damaged.tons = design.displacement;
        damaged.hull = same_share(damaged.hull, damaged.max_hull, design.hull);
        damaged.max_hull = design.hull;
      }
    }
    EffectsMsg {
      round: results.round,
      effects: results.effects.iter().filter(|effect| !gives_away(effect)).cloned().collect(),
      summary,
    }
  }
}

/// Scales what is left of one whole to the same share of another.
///
/// # Arguments
/// * `left` - What is left.
/// * `whole` - What it is left of.
/// * `of` - The other whole.
///
/// # Returns
/// The same share of `of`, rounded up so that only nothing gives nothing.
#[must_use]
pub(crate) fn same_share(left: u32, whole: u32, of: u32) -> u32 {
  let share = (u64::from(left) * u64::from(of)).div_ceil(u64::from(whole.max(1)));
  u32::try_from(share).unwrap_or(u32::MAX).min(of)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::action::ShipAction;
  use crate::entity::Vec3;
  use crate::payloads::{ChangeRole, DisguiseChoice, MessageCategory, Role, SetShipTeam, ShipActionMsg};
  use crate::ship::{
    config_test_ship_templates, get_ship_template, PowerSystem, Stealth, Weapon, WeaponMount, WeaponType,
  };
  use cgmath::Zero;
  use rand::rngs::SmallRng;
  use rand::SeedableRng;
  use serde_json::json;

  const HOLOGRAM: PowerSystem = PowerSystem::Feature(0);

  fn choice(name: &str, design: &str) -> SetDisguise {
    SetDisguise {
      ship_name: "Executor".to_string(),
      disguise: Some(DisguiseChoice {
        name: name.to_string(),
        design: design.to_string(),
      }),
    }
  }

  fn missile() -> Weapon {
    Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 1)
  }

  /// Executor, a Blue Harrier disguised as the Gazelle "Beagle" with her
  /// hologram running, a Blue friend and a Red foe who is shooting at her.
  async fn disguised() -> Entities {
    config_test_ship_templates().await;
    let mut world = Entities::new();
    for (x, (name, design, team)) in [
      ("Executor", "HMS Executor", Team::Blue),
      ("Friend", "Buccaneer", Team::Blue),
      ("Foe", "Buccaneer", Team::Red),
    ]
    .into_iter()
    .enumerate()
    {
      let design = get_ship_template(design).unwrap();
      let position = Vec3::new(f64::from(u32::try_from(x).unwrap()) * 1e6, 0.0, 0.0);
      world.add_ship(name.to_string(), position, Vec3::zero(), &design, None, None);
      world.ships.get_mut(name).unwrap().team = Some(team);
    }
    world.ships.get_mut("Executor").unwrap().set_online(HOLOGRAM, true);
    let foe = world.ships.get_mut("Foe").unwrap();
    foe.contacts = vec!["Executor".to_string()];
    foe.sensor_locks = vec!["Executor".to_string()];
    world.launch_missile("Foe", "Executor", missile(), 1).unwrap();
    world.launch_missile("Executor", "Foe", missile(), 1).unwrap();
    world.actions = vec![
      ("Executor".to_string(), vec![ShipAction::Jump { engineer: 0 }]),
      (
        "Foe".to_string(),
        vec![ShipAction::SensorLock {
          target: "Executor".to_string(),
          operator: 0,
        }],
      ),
    ];
    world
      .set_disguise(&choice(" Beagle ", "Gazelle"), get_ship_template("Gazelle"))
      .unwrap();
    world
  }

  /// A message as the crews of these ships are sent it.
  fn sent(world: &Entities, own: &[&str], message: &ResponseMsg) -> Value {
    world
      .disguises_against(Viewer::Crew(own))
      .and_then(|disguises| disguises.put_on(message).unwrap())
      .unwrap_or_else(|| serde_json::to_value(message).unwrap())
  }

  fn sent_world(world: &Entities, own: &[&str]) -> Value {
    sent(world, own, &ResponseMsg::EntityResponse(Box::new(world.clone())))["EntityResponse"].take()
  }

  fn assert_secret(value: &Value) {
    let text = value.to_string();
    for secret in ["Executor", "Harrier", "olograph", "disguise"] {
      assert!(!text.contains(secret), "{secret} is in {text}");
    }
  }

  fn ship<'a>(world: &'a Value, name: &str) -> &'a Value {
    let ships = world["ships"].as_array().unwrap();
    ships.iter().find(|ship| ship["name"] == name).unwrap()
  }

  /// The other side is sent the ship she looks like, under that name wherever
  /// the world names her, and nothing that says otherwise.
  #[test_log::test(tokio::test)]
  async fn the_other_side_sees_only_the_disguise() {
    let mut world = disguised().await;
    world.ships.get_mut("Executor").unwrap().current_hull = 40;
    let seen = sent_world(&world, &["Foe"]);
    assert_secret(&seen);
    let beagle = ship(&seen, "Beagle");
    let gazelle = get_ship_template("Gazelle").unwrap();
    assert_eq!(beagle["design"], "Gazelle");
    assert_eq!(
      beagle["current_hull"],
      gazelle.hull.div_ceil(2),
      "half her hull, as 40 of 80 is"
    );
    let foe = ship(&seen, "Foe");
    assert_eq!(foe["contacts"], json!(["Beagle"]));
    assert_eq!(foe["sensor_locks"], json!(["Beagle"]));
    assert_eq!(
      seen["actions"],
      json!([["Foe", [{"SensorLock": {"target": "Beagle", "operator": 0}}]]])
    );
    assert!(seen["next_turn"]["Beagle"].is_object());

    // Someone watching, or on no side, sees no more than that.
    assert_secret(&sent_world(&world, &[]));
    // The AI service can read it.
    let read: Entities = serde_json::from_value(seen).unwrap();
    assert!(read.ships.contains_key("Beagle"));
  }

  /// Her own crew, her side and the referee see the real ship.
  #[test_log::test(tokio::test)]
  async fn her_own_side_sees_through_it() {
    let world = disguised().await;
    assert!(world.disguises_against(Viewer::Referee).is_none());
    for own in ["Executor", "Friend"] {
      let seen = sent_world(&world, &[own]);
      assert_eq!(ship(&seen, "Executor")["design"], "HMS Executor");
      assert_eq!(
        ship(&seen, "Executor")["disguise"],
        json!({"name": "Beagle", "design": "Gazelle"})
      );
    }
    // A ship on no side answers only to her own crew.
    let mut world = world;
    let request = SetShipTeam {
      ship_name: "Executor".to_string(),
      team: None,
    };
    world.set_ship_team(&request).unwrap();
    assert_secret(&sent_world(&world, &["Friend"]));
    assert!(world.disguises_against(Viewer::Crew(&["Executor"])).is_none());
  }

  /// Orders to hunt her by name stay as written: put the name she shows in
  /// them, and they would say which ship she is.
  #[test_log::test(tokio::test)]
  async fn orders_that_name_her_are_left_alone() {
    let mut world = disguised().await;
    world.ships.get_mut("Foe").unwrap().orders = Some("Find Executor.".to_string());
    let seen = sent_world(&world, &["Foe"]);
    assert_eq!(ship(&seen, "Foe")["orders"], "Find Executor.");
  }

  /// What her side writes about her stays on her side, and the name of a
  /// squadron there is put as the others know it.
  #[test_log::test(tokio::test)]
  async fn her_sides_words_do_not_reach_the_others() {
    let mut world = disguised().await;
    let friend = world.ships.get_mut("Friend").unwrap();
    friend.orders = Some("Escort Executor out.".to_string());
    friend.fleet_orders = Some("Get Executor home.".to_string());
    friend.squadron_orders = Some("Screen Executor.".to_string());
    let report = json!({"round": 1, "status": "Deciding", "plan": "Screen Executor", "rationale": "Covering Executor"});
    friend.ai_report = Some(serde_json::from_value(report).unwrap());
    friend.squadron = Some("Executor".to_string());
    let seen = sent_world(&world, &["Foe"]);
    assert_secret(&seen);
    assert_eq!(ship(&seen, "Friend")["squadron"], "Beagle");
    let seen = sent_world(&world, &["Executor"]);
    assert_eq!(ship(&seen, "Friend")["orders"], "Escort Executor out.");
    assert_eq!(ship(&seen, "Friend")["ai_report"]["plan"], "Screen Executor");
  }

  /// A squadron keeps the name its own side gives it, whatever it shares it
  /// with, both in requests and in the world.
  #[test_log::test(tokio::test)]
  async fn a_squadrons_name_is_its_own() {
    let mut world = disguised().await;
    world.ships.get_mut("Foe").unwrap().squadron = Some("Executor".to_string());
    assert_eq!(ship(&sent_world(&world, &["Foe"]), "Foe")["squadron"], "Executor");
    let disguises = world.disguises_against(Viewer::Crew(&["Foe"])).unwrap();
    for request in [
      json!({"SetSquadron": {"ships": ["Foe"], "squadron": "Beagle"}}),
      json!({"RenameSquadron": {"team": "Red", "from": "Beagle", "to": "Beagle Two"}}),
    ] {
      let read = disguises.see_past(serde_json::from_value(request.clone()).unwrap());
      assert_eq!(serde_json::to_value(read).unwrap(), request);
    }
  }

  /// A ship named as a system is named doesn't change what is switched off.
  #[test_log::test(tokio::test)]
  async fn systems_switched_off_are_not_ships() {
    let mut world = disguised().await;
    world.ships.get_mut("Foe").unwrap().set_online(PowerSystem::Jump, false);
    world.rename("Executor", "Jump").unwrap();
    let seen = sent_world(&world, &["Foe"]);
    assert_eq!(ship(&seen, "Foe")["offline"], json!(["Jump"]));
    assert!(serde_json::from_value::<Entities>(seen).is_ok());
  }

  /// Once she has left play in her disguise, results still keep quiet about
  /// her hologram, and a ship that takes her real name is seen as herself.
  #[test_log::test(tokio::test)]
  async fn a_ship_that_left_leaves_no_trace_of_the_hologram() {
    let mut world = disguised().await;
    world.remove("Executor").unwrap();
    let line = "%s fails to switch off Holographic hull.".to_string();
    let results = ResponseMsg::Effects(EffectsMsg {
      round: 1,
      effects: vec![EffectMsg::about("Executor", MessageCategory::Detection, line)],
      summary: RoundSummary::default(),
    });
    assert_eq!(sent(&world, &["Foe"], &results)["Effects"]["effects"], json!([]));

    world.rename("Friend", "Executor").unwrap();
    let seen = sent_world(&world, &["Foe"]);
    assert_eq!(ship(&seen, "Executor")["design"], "Buccaneer");
  }

  /// With the hologram off or short of Power she is seen as she is, but the
  /// disguise her crew has ready stays theirs.
  #[test_log::test(tokio::test)]
  async fn it_shows_only_while_the_hologram_runs() {
    let mut world = disguised().await;
    world.ships.get_mut("Executor").unwrap().set_online(HOLOGRAM, false);
    let seen = sent_world(&world, &["Foe"]);
    assert_eq!(ship(&seen, "Executor")["design"], "HMS Executor");
    assert!(!seen.to_string().contains("Beagle"));

    let executor = world.ships.get_mut("Executor").unwrap();
    executor.set_online(HOLOGRAM, true);
    assert!(executor.disguise_showing().is_some());
    executor.current_power = 60;
    assert!(executor.disguise_showing().is_none(), "no Power for it");
  }

  /// The coating works only while the hologram doesn't, disguise or not.
  #[test_log::test(tokio::test)]
  async fn the_hologram_switches_the_stealth_coating_off() {
    let mut world = disguised().await;
    let executor = world.ships.get_mut("Executor").unwrap();
    executor.disguise = None;
    assert_eq!(executor.stealth(), None);
    executor.set_online(HOLOGRAM, false);
    assert_eq!(executor.stealth(), Some(Stealth::Advanced));
  }

  /// The results name her as the others know her, leave out the line about
  /// the hologram, and give the hull of the ship she looks like.
  #[test_log::test(tokio::test)]
  async fn results_do_not_give_her_away() {
    let world = disguised().await;
    let about = |ship: &str, content: &str| EffectMsg::about(ship, MessageCategory::Detection, content.to_string());
    let results = ResponseMsg::Effects(EffectsMsg {
      round: 1,
      effects: vec![
        about("Executor", "%s brings Holographic hull back online."),
        about("Foe", "%s fires at %t.").at("Executor"),
      ],
      summary: RoundSummary::default(),
    });
    let seen = sent(&world, &["Foe"], &results);
    assert_secret(&seen);
    let effects = seen["Effects"]["effects"].as_array().unwrap();
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0]["target"]["name"], "Beagle");
    let error = ResponseMsg::Error("Executor's drive: no contact on Executor.".to_string());
    assert_eq!(sent(&world, &["Foe"], &error)["Error"], "Beagle's drive: no contact on Beagle.");
  }

  /// A ship destroyed in her disguise keeps it, though the hits that destroy
  /// her take her Power first and her missiles still name her.
  #[test_log::test(tokio::test)]
  async fn a_destroyed_ship_keeps_her_secret() {
    let mut world = disguised().await;
    world.actions.clear();
    // Far enough for her missile to be in flight still.
    world.ships.get_mut("Foe").unwrap().set_position(Vec3::new(1e8, 0.0, 0.0));
    let executor = world.ships.get_mut("Executor").unwrap();
    executor.current_hull = 0;
    let (effects, summary) = world.play_round(&mut SmallRng::seed_from_u64(0), true);
    assert!(!world.ships.contains_key("Executor"));
    assert!(world.missiles.values().any(|missile| missile.source == "Executor"));
    assert!(!effects.is_empty() && !summary.losses.is_empty());
    let results = ResponseMsg::Effects(EffectsMsg {
      round: 1,
      effects,
      summary,
    });
    let seen = sent(&world, &["Foe"], &results);
    assert_secret(&seen);
    assert_eq!(seen["Effects"]["summary"]["losses"][0]["ship"]["name"], "Beagle");
    assert_secret(&sent_world(&world, &["Foe"]));
    assert_eq!(
      world.set_disguise(&choice("Other", "Gazelle"), None).unwrap_err(),
      "Unable to find ship Executor to disguise."
    );
  }

  /// Orders against the ship they see reach the real one, and so does someone
  /// taking a station aboard her.
  #[test_log::test(tokio::test)]
  async fn requests_mean_the_real_ship() {
    let world = disguised().await;
    let disguises = world.disguises_against(Viewer::Crew(&["Foe"])).unwrap();
    let action = |target: &str| {
      let action = ShipAction::JamComms {
        target: target.to_string(),
        operator: 0,
      };
      RequestMsg::ModifyActions(ShipActionMsg::from([("Foe".to_string(), vec![action])]))
    };
    let read = |request| serde_json::to_value(disguises.see_past(request)).unwrap();
    let want = |request| serde_json::to_value::<RequestMsg>(request).unwrap();
    assert_eq!(read(action("Beagle")), want(action("Executor")));
    let role = |ship: &str| {
      RequestMsg::SetRole(ChangeRole {
        roles: vec![Role::Pilot],
        ship: Some(ship.to_string()),
        ships: vec![],
      })
    };
    assert_eq!(read(role("Beagle")), want(role("Executor")));
  }

  #[test_log::test(tokio::test)]
  async fn a_disguise_must_make_sense() {
    let mut world = disguised().await;
    let gazelle = get_ship_template("Gazelle");
    let mut refused = |request: SetDisguise, why: &str| {
      let problem = world.set_disguise(&request, gazelle.clone()).unwrap_err();
      assert!(problem.contains(why), "{problem}");
    };
    refused(choice("  ", "Gazelle"), "needs a name");
    refused(choice(&"x".repeat(MAX_DISGUISE_NAME + 1), "Gazelle"), "longer than");
    refused(choice("Foe", "Gazelle"), "already in use");
    let mut plain = choice("Beagle", "Gazelle");
    plain.ship_name = "Foe".to_string();
    refused(plain, "no holographic hull");
    assert!(world.set_disguise(&choice("Beagle", "Nothing"), None).is_err());
    assert_eq!(world.rename("Foe", "Beagle").unwrap_err(), "Name 'Beagle' is already in use.");
    // Her own name in another class is allowed, and so is no disguise.
    world.set_disguise(&choice("Executor", "Gazelle"), gazelle).unwrap();
    assert_eq!(ship(&sent_world(&world, &["Foe"]), "Executor")["design"], "Gazelle");
    let clear = SetDisguise {
      ship_name: "Executor".to_string(),
      disguise: None,
    };
    world.set_disguise(&clear, None).unwrap();
    assert!(!world.has_disguises());
  }

  /// A saved scenario keeps the disguise, and one that clashes is refused.
  #[test_log::test(tokio::test)]
  async fn a_scenario_file_keeps_the_disguise() {
    let world = disguised().await;
    let file = String::from_utf8(world.to_scenario_file_json().unwrap()).unwrap();
    let loaded = Entities::load_from_bytes(file.as_bytes(), "test.json").unwrap();
    assert_eq!(loaded.ships["Executor"].disguise.as_ref().unwrap().design.name, "Gazelle");
    let clash = file.replace("Beagle", "Friend");
    assert!(Entities::load_from_bytes(clash.as_bytes(), "test.json").is_err());
  }

  #[test]
  fn only_whole_names_are_replaced() {
    let names = Names::new(
      [("Ex".to_string(), "Beagle".to_string())].into_iter(),
      ["Ex II".to_string()].into_iter(),
    );
    assert_eq!(
      names.apply("Ex's shot at Ex II: Exact, rEx, Ex"),
      "Beagle's shot at Ex II: Exact, rEx, Beagle"
    );
    assert_eq!(names.apply("Ex::Foe::1F"), "Beagle::Foe::1F");
    assert_eq!(names.apply("né Ex—é"), "né Beagle—é");
  }
}
