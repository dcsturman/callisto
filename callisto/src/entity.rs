// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(
  clippy::unwrap_used,
  clippy::expect_used,
  clippy::wildcard_enum_match_arm,
  clippy::clone_on_ref_ptr,
  clippy::redundant_clone,
  clippy::panic
)]

use cgmath::{InnerSpace, Vector3};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::payloads::{
  AddPlanetMsg, AddShipMsg, EffectMsg, EngineerActionResult, MessageCategory, OrdersScope, SetAiReport,
  SetPilotActions, SetPlanMsg, SetShipController, SetShipEmissions, SetShipTeam, SetSoftwareRunning, ShipActionMsg,
};
use rand::RngCore;

use serde_with::serde_as;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Debug;
use std::sync::Arc;
use tracing::{event, Level};
use ts_rs::TS;

use crate::action::{
  boost_for_detection, boost_for_engineer, boost_for_sensor, check_action_count, engineer_of, merge,
  sensor_operator_of, BoostMap, BoostTarget, ShipAction, ShipActionList,
};
use crate::combat::{
  aim_fire_actions, apply_crit, bomb_pumped_penalty, build_point_defense_tallies, create_sand_counts, find_range_band,
  land_fire, meet_with_sand, point_defense_messages, roll_battery_pool, roll_dice, roll_point_defense_checks,
  roll_screen_pool, volley, Fire, HitMods, InterceptPools, STANDARD_ROLL_THRESHOLD,
};
use crate::cover;
use crate::crew::Crew;
use crate::disguise::FormerDisguise;
use crate::gravity::{
  self, avoid_within, Avoidance, Body, CollisionWarning, GravityReport, NextTurn, ASSIGN_LOOKAHEAD, GUARD_LOOKAHEAD,
};
use crate::limits::{
  check_magazine, check_mounts, check_value, check_vector, check_weapons, MAX_DISTANCE, MAX_PLANETS, MAX_PLANET_MASS,
  MAX_PLANET_RADIUS, MAX_PLAN_OPERATIONS, MAX_SPEED,
};
use crate::missile::{launch_note, Missile};
use crate::planet::{GravityWells, Planet, PlanetVisualEffect};
use crate::read_local_or_cloud_file;
use crate::rules_tables::{
  countermeasures_mod, detection_modifier_terms, detection_modifiers, jam_operators, Emissions, SENSOR_QUALITY_MOD,
};
use crate::ship::get_ship_templates_snapshot;
use crate::ship::Weapon;
use crate::ship::{
  spinal_problems, with_ship_templates_for_deserialization, BridgeStation, Controller, Firing, FlightPlan, Post,
  PowerSystem, Range, Ship, ShipDesignTemplate, ShipSystem, Team, MAX_SQUADRON,
};
use crate::software::SoftwareKind;
use crate::warhead::Warhead;

#[allow(unused_imports)]
use crate::{debug, error, info, warn, LOG_FILE_USE};

pub const DELTA_TIME: u64 = 360;
pub const DELTA_TIME_F64: f64 = 360.0;

pub const DEFAULT_ACCEL_DURATION: u64 = 50000;

/// At or above this a body is a star, for the jump speed DM: about a brown
/// dwarf, 0.05 Suns. Gas giants are far below it.
pub const STAR_MASS_KG: f64 = 1e29;

/// House rule: speed relative to the nearest star spoils a jump check, DM-1
/// for each power of ten of it in km/s from this one up: -1 at 10 km/s, -2 at
/// 100, -3 at 1,000, -4 at 10,000. A ship can jump at any speed, but a fast
/// one risks misjumping, so ships brake before the line -- and pirates wait
/// just inside it. Carrying speed through jump was rejected: it would make any
/// rock with a jump drive a planet-killer.
pub const JUMP_SPEED_FIRST_DM: f64 = 10_000.0;

/// How far past a body's 100-diameter limit the jump shadow is put, as a
/// share of the limit: the body moves on while she flies there, and a point
/// just on its edge would be inside again by the time she arrived.
pub const JUMP_SHADOW_MARGIN: f64 = 1.02;

/// A ship's speed relative to the nearest star, and the DM it puts on her
/// jump check (house rule: speed spoils a jump).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
pub struct JumpSpeed {
  /// The star she is measured against.
  pub star: String,
  /// Her speed relative to it, in m/s.
  pub speed: f64,
  /// The DM on her jump check: 0, or less.
  pub dm: i16,
}
// We will use 4 sig figs for every physics constant we import.
// This is the value of 1 (earth) gravity in m/s^2
pub const G: f64 = 9.807_000_000;
pub type Vec3 = Vector3<f64>;

pub trait Entity: Debug + PartialEq + Serialize + Send + Sync {
  fn get_name(&self) -> &str;
  fn set_name(&mut self, name: String);
  fn get_position(&self) -> Vec3;
  fn set_position(&mut self, position: Vec3);
  fn get_velocity(&self) -> Vec3;
  fn set_velocity(&mut self, velocity: Vec3);
}

#[derive(Serialize, Deserialize, Debug)]
pub enum UpdateAction {
  ShipImpact {
    ship: String,
    missile: String,
  },
  ExhaustedMissile {
    name: String,
  },
  ShipDestroyed,
  /// The ship flew into a body.
  ShipCrashed {
    body: String,
  },
}

#[serde_as]
#[derive(Default, TS)]
#[ts(as = "WireEntities<'static>")]
pub struct Entities {
  pub ships: BTreeMap<String, Ship>,
  pub missiles: BTreeMap<String, Missile>,
  pub planets: BTreeMap<String, Planet>,
  pub next_missile_id: u32,

  // Actions queued up for when the turn ends.
  // They are more ephemeral than the objects above, but are global state
  // so we store them here so that Entities the single global-state object for a server.
  pub actions: ShipActionList,
  pub metadata: MetaData,

  // Basename of the scenario file this Entities was loaded from (e.g.
  // "planetfun.json"). Empty for scenarios created from scratch in the builder.
  // Stored separately from MetaData because the file name is the disk identity,
  // distinct from the human-readable display name in `metadata.name`. Not
  // serialized into scenario files (the file knows its own name) but is sent
  // over the WS so the client can pre-populate save dialogs.
  pub filename: String,

  /// The round now being played, counting from 1.
  ///
  /// On the wire, so a client can tell the `EntityResponse` that opens a round
  /// from one sent because somebody changed a plan, and so the header can say
  /// where the fight has got to. Never in a scenario file: a saved scenario
  /// opens at the start, and Reset goes back to it.
  pub round: u32,

  /// The ships that have jumped out of the scenario, and whether they got
  /// away or misjumped. A ship that leaves is otherwise simply gone, exactly
  /// as if destroyed, and an Escape side's whole goal is the difference. On
  /// the wire for the victory screen; never in a scenario file.
  pub departed: Vec<Departure>,

  /// The ships destroyed in the round just played, in flight or on a
  /// carrier's deck, as they were when they went: what was done to them
  /// (`Ship::taken`) is the round summary's, and the live list no longer has
  /// them. Never on the wire.
  pub wrecks: Vec<Ship>,

  /// The ships that have launched missiles, by name, as of the last round
  /// they were in play for with one in flight. Never on the wire.
  pub launchers: BTreeMap<String, Launcher>,

  /// The ships that jumped out in the round just played, as they were when
  /// they went, kept for the round summary as `wrecks` is. Never on the wire.
  pub jumped: Vec<Ship>,

  /// Ships the referee is holding back, to release into play when the story
  /// calls for them: the corsair that turns up at the jump limit. Out of play
  /// entirely -- nothing in a round reads this list -- and sent only to a
  /// referee (the processor strips them for everyone else). A scenario file marks
  /// them `"reserve": true` among its ships.
  pub reserves: Vec<Ship>,

  /// The disguises of ships that left play wearing them, by their real names.
  /// Never on the wire.
  pub former_disguises: BTreeMap<String, FormerDisguise>,
}

/// What is kept of a ship that has launched missiles, for when they arrive
/// after she has left play.
#[derive(Debug, Clone)]
pub struct Launcher {
  /// Her design, whose tech level is her missiles' own.
  design: Arc<ShipDesignTemplate>,
  /// Her side, which her missiles' hits are credited to.
  pub team: Option<Team>,
}

impl Launcher {
  /// The ship to resolve an attack by, for a missile whose launcher has left
  /// play. The missile guides itself, so it gets nothing from her: no sensor
  /// lock and no software, but none of her damage either.
  ///
  /// # Arguments
  /// * `launcher` - What is known of the ship, or `None` for a missile a
  ///   scenario started without her.
  /// * `missile` - The missile arriving.
  ///
  /// # Returns
  /// An undamaged ship of her name, design and side, where the missile is.
  fn stand_in(launcher: Option<&Launcher>, missile: &Missile) -> Ship {
    let design = launcher.map_or_else(Arc::default, |launcher| Arc::clone(&launcher.design));
    let mut ship = Ship::new(
      missile.source.clone(),
      missile.get_position(),
      missile.get_velocity(),
      &design,
      None,
      None,
    );
    ship.software_running.clear();
    ship.team = launcher.and_then(|launcher| launcher.team);
    ship
  }
}

/// A ship that jumped out of the scenario.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, TS)]
#[ts(optional_fields)]
pub struct Departure {
  pub name: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub team: Option<crate::ship::Team>,
  /// Got away: a successful jump. A misjump also leaves, but the ship is
  /// lost in jump space, which is no escape.
  pub safe: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default, TS)]
pub struct MetaData {
  // All fields default to empty so legacy scenario files (e.g. ones written
  // before `owner` existed) still deserialize. Without these defaults a single
  // missing field drops the whole scenario from the picker — saw exactly that
  // on canary where existing GCS scenarios predated the owner field.
  #[serde(default)]
  pub name: String,
  #[serde(default)]
  pub description: String,
  #[serde(default)]
  pub owner: String,
  /// How many rounds the scenario lasts, if it has a limit: a Hold side still
  /// at its post when they are up has won. Absent, a game runs until one
  /// side is gone. Only for Hold scenarios: in any other, a losing side
  /// could run out the clock.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub rounds: Option<u32>,
  /// How many of an Escape side's ships must jump out safely for it to have
  /// escaped. Absent, more than two-thirds of them. The victory screen
  /// judges it; training scores the share that got away.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub escape_needed: Option<u32>,
  /// The scenario's sides and their ships, for the new-game screen to offer
  /// each side to people or the AI. Filled in when the scenario list is
  /// loaded; never written to a scenario file.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub sides: Vec<ScenarioSide>,
  /// Where the camera starts when the scenario is opened: the shot its author
  /// set up, rather than the system's origin. Absent, the default view.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub camera: Option<OpeningView>,
}

/// A camera placement: where it is, in metres, and which way it faces, as the
/// client's quaternion `[x, y, z, w]`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, TS)]
pub struct OpeningView {
  pub position: [f64; 3],
  pub quaternion: [f64; 4],
}

/// One side of a scenario as the new-game screen shows it: its team's name
/// (`Unaligned` for ships on none) and its ships.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default, TS)]
pub struct ScenarioSide {
  pub team: String,
  pub ships: Vec<ScenarioShip>,
}

/// A ship on a [`ScenarioSide`], and whether the scenario file has the AI
/// crew her.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default, TS)]
pub struct ScenarioShip {
  pub name: String,
  pub ai: bool,
}

impl PartialEq for Entities {
  fn eq(&self, other: &Self) -> bool {
    self.reserves == other.reserves
      && self.ships.len() == other.ships.len()
      && self.missiles.len() == other.missiles.len()
      && self.planets.len() == other.planets.len()
      && self.ships.keys().all(|k| other.ships.contains_key(k))
      && self.missiles.keys().all(|k| other.missiles.contains_key(k))
      && self.planets.keys().all(|k| other.planets.contains_key(k))
      && self.ships.keys().all(|k| self.ships[k].eq(&other.ships[k]))
      && self.missiles.keys().all(|k| self.missiles[k].eq(&other.missiles[k]))
      && self.planets.keys().all(|k| self.planets[k].eq(&other.planets[k]))
  }
}

/// What a ship is giving off this round, for anyone looking for it.
/// The longest a squadron's name may be.
const MAX_SQUADRON_NAME: usize = 40;

/// A squadron name as given, trimmed, if it is one: not empty and not too
/// long.
fn squadron_name(name: &str) -> Result<&str, String> {
  let name = name.trim();
  if name.is_empty() {
    return Err("A squadron needs a name.".to_string());
  }
  if name.chars().count() > MAX_SQUADRON_NAME {
    return Err(format!("A squadron's name is at most {MAX_SQUADRON_NAME} characters."));
  }
  Ok(name)
}

pub(crate) fn emissions_of(ship: &Ship, fired: bool) -> Emissions {
  Emissions {
    active_sensors: ship.active_sensors,
    thrust_g: ship.thrust_in_g(),
    power_plant: ship.current_power > 0,
    fired_weapons: fired,
    crit_severity: ship.total_crit_severity(),
    transmitting: ship.is_transmitting(),
  }
}

/// The detection DM, term by term, for `observer` looking for `target` while
/// it gives off `emissions`: what the observer brings, then what the target
/// gives away.
///
/// The one place the sum is made. The detection pass rolls against it, and
/// the AI's detection table works out its odds from it, with the emissions a
/// posture would give, so what the AI expects is what the dice then do.
pub(crate) fn detection_terms(observer: &Ship, target: &Ship, emissions: Emissions) -> Vec<(&'static str, i16)> {
  let mut terms = vec![
    ("sensor grade", SENSOR_QUALITY_MOD[observer.current_sensors as usize]),
    // Detection is not an action anyone queues, so it is not one operator's
    // check: the watch as a whole is looking, and the best of them is who
    // notices.
    ("sensor skill", i16::from(observer.get_crew().get_sensors())),
    // What the watch carries into every check: crew lost to criticals and
    // radiation (High Guard pp. 27, 31).
    ("crew", observer.crew_dm()),
  ];
  terms.extend(detection_modifier_terms(observer.design.tl, target.design.tl, target.stealth()));
  terms.extend(emissions.detection_terms());
  if target.landed.is_some() {
    terms.push(("landed", LANDED_DM));
  }
  terms
}

/// The detection DM for a ship down on a planet's surface, lost against the
/// ground's own heat and clutter. A house rule: Traveller has none, but a
/// grounded ship with her power down should be very hard to find, and a
/// stealthy one next to impossible (see FAQ.md).
pub(crate) const LANDED_DM: i16 = -4;

/// The line for a contact lost because a planet or moon came between.
fn hidden_by_effect(observer: &str, target: &str, body: &str) -> EffectMsg {
  EffectMsg::about(
    observer,
    MessageCategory::Detection,
    format!("%s has lost sensor contact with %t: {body} is in the way."),
  )
  .at(target)
}

/// The effect reported when a ship is ordered to act on something it cannot see.
///
/// Phrased for the referee log rather than as an error: the order was given,
/// the crew simply has nothing to aim at.
/// One line describing a sensor check: what was rolled, what modified it, and
/// how it came out.
///
/// Emitted for every check actually made, hit or miss. A referee watching a
/// stealth ship stay hidden for six rounds wants to know whether the rolls were
/// close or whether the target was never findable at all, and that is not
/// something you can infer from silence.
fn detection_roll_effect(
  observer: &str, target: &str, roll: u8, dm: i16, total: i32, outcome: &str, terms: &[(&str, i16)],
) -> EffectMsg {
  // Only the terms that did something; a quiet target keeps the line short.
  let breakdown = terms
    .iter()
    .filter(|(_, value)| *value != 0)
    .map(|(name, value)| format!("{name} {value:+}"))
    .collect::<Vec<_>>()
    .join(", ");
  let breakdown = if breakdown.is_empty() {
    String::new()
  } else {
    format!(" ({breakdown})")
  };
  // Opens like the other checks Callisto reports — "with roll N and DM N" —
  // but ends on the total against the target number rather than on Effect.
  // Detection is pass or fail: the margin buys nothing here, unlike jamming,
  // where Effect decides how many missiles die.
  EffectMsg::outcome(
    observer,
    MessageCategory::Detection,
    format!("%s sensor check on %t: {outcome}."),
    total >= 8,
  )
  .at(target)
  .rolled(format!("roll {roll} DM {dm:+}{breakdown} = {total} vs 8"))
}

/// " Power spare: 12." or the shortfall, for the end of a power order.
fn power_note(spare: Option<u32>) -> String {
  spare.map_or_else(
    || " The ship is still drawing more Power than it makes.".to_string(),
    |spare| format!(" Power spare: {spare}."),
  )
}

/// An engineer's check, reading like the sensop's: the roll, the DM with each
/// term that did something named, and the total against the target number.
/// Returns the total, floored at zero, with that text.
fn engineer_check(roll: u8, terms: &[(&str, i16)], target: u8) -> (u8, String) {
  let dm: i16 = terms.iter().map(|(_, value)| value).sum();
  let total = u8::try_from((i16::from(roll) + dm).max(0)).unwrap_or(u8::MAX);
  let breakdown = terms
    .iter()
    .filter(|(_, value)| *value != 0)
    .map(|(name, value)| format!("{name} {value:+}"))
    .collect::<Vec<_>>()
    .join(", ");
  let breakdown = if breakdown.is_empty() {
    String::new()
  } else {
    format!(" ({breakdown})")
  };
  (total, format!("roll {roll} DM {dm:+}{breakdown} = {total} vs {target}"))
}

/// One sensor-operator check against a fixed target number.
///
/// Same shape as `detection_roll_effect` deliberately: every check a sensop
/// makes should read the same way, so a referee can see why one failed without
/// reaching for the debug log.
fn sensor_check_effect(
  actor: &str, action: &str, other: Option<&str>, roll: u8, dm: i16, target_number: i16, outcome: &str,
) -> EffectMsg {
  let total = i16::from(roll) + dm;
  // Jamming inbound missiles is the one sensop check with no second ship in it.
  let subject = other.map_or_else(|| action.to_string(), |_| format!("{action} %t"));
  let effect = EffectMsg::outcome(
    actor,
    MessageCategory::Detection,
    format!("%s {subject}: {outcome}."),
    total >= target_number,
  )
  .rolled(format!("roll {roll} DM {dm:+} = {total} vs {target_number}"));
  match other {
    Some(other) => effect.at(other),
    None => effect,
  }
}

/// An opposed sensor check, where there is no target number -- only the other
/// A ship sharing its picture: its name, where it is, and what it holds.
type HandoffHost = (String, Vec3, Vec<String>);

/// "Alpha", "Alpha and Beta", "Alpha, Beta and Gamma" -- for a list in a
/// sentence rather than a log dump.
fn join_names<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
  let names: Vec<&str> = names.into_iter().map(String::as_str).collect();
  match names.as_slice() {
    [] => String::new(),
    [one] => (*one).to_string(),
    [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
  }
}

/// ship's roll. Both sides are shown, because "failed" against a 12 and against
/// a 4 are very different pieces of information.
fn opposed_check_effect(
  actor: &str, action: &str, other: &str, acting: (u8, i16), opposing: (u8, i16), outcome: &str,
) -> EffectMsg {
  let (roll, dm) = acting;
  let (other_roll, other_dm) = opposing;
  let mine = i16::from(roll) + dm;
  let theirs = i16::from(other_roll) + other_dm;
  EffectMsg::outcome(
    actor,
    MessageCategory::Detection,
    format!("%s {action} %t: {outcome}."),
    // An opposed check is won by beating the other side, ties going to the
    // ship being acted upon (p. 78).
    mine > theirs,
  )
  .at(other)
  .rolled(format!(
    "roll {roll} DM {dm:+} = {mine}, against roll {other_roll} DM {other_dm:+} = {theirs}"
  ))
}

pub(crate) fn no_contact_effect(ship_name: &str, target: &str, verb: &str) -> EffectMsg {
  EffectMsg::about(
    ship_name,
    MessageCategory::Detection,
    format!("%s has no sensor contact on %t and cannot {verb} it."),
  )
  .at(target)
}

impl Entities {
  /// Where a post is now: the body's position, or the point itself. `None`
  /// for a body the scenario does not have.
  #[must_use]
  pub fn post_position(&self, post: &Post) -> Option<Vec3> {
    match post {
      Post::Body(name) => self.planets.get(name).map(Entity::get_position),
      Post::At([x, y, z]) => Some(Vec3::new(*x, *y, *z)),
    }
  }

  /// The scenario's sides, by team, and their ships, both in name order: what
  /// the new-game screen offers to people or the AI.
  #[must_use]
  pub fn sides(&self) -> Vec<ScenarioSide> {
    let mut sides = std::collections::BTreeMap::<String, Vec<ScenarioShip>>::new();
    // The craft aboard a carrier are the side's ships too: they are what the
    // new-game screen hands to the AI or to people, and they launch later.
    // Reserves too: the new-game screen is where the AI is handed the corsair
    // the referee will release later.
    let live: Vec<Ship> = self.ships.values().cloned().collect();
    for ship in live.iter().chain(&self.reserves) {
      for ship in std::iter::once(ship).chain(&ship.embarked) {
        let team = ship.team.map_or_else(|| "Unaligned".to_string(), |team| format!("{team:?}"));
        sides.entry(team).or_default().push(ScenarioShip {
          name: ship.get_name().to_string(),
          ai: ship.controller == Controller::Ai,
        });
      }
    }
    sides
      .into_iter()
      .map(|(team, mut ships)| {
        ships.sort_by(|a, b| a.name.cmp(&b.name));
        ScenarioSide { team, ships }
      })
      .collect()
  }

  #[must_use]
  pub fn new() -> Self {
    Entities {
      ships: BTreeMap::new(),
      missiles: BTreeMap::new(),
      planets: BTreeMap::new(),
      next_missile_id: 0,
      actions: vec![],
      metadata: MetaData::default(),
      filename: String::new(),
      round: 1,
      departed: Vec::new(),
      wrecks: Vec::new(),
      launchers: BTreeMap::new(),
      jumped: Vec::new(),
      reserves: Vec::new(),
      former_disguises: BTreeMap::new(),
    }
  }

  #[must_use]
  pub fn len(&self) -> usize {
    self.ships.len() + self.missiles.len() + self.planets.len()
  }

  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.ships.is_empty() && self.missiles.is_empty() && self.planets.is_empty()
  }

  /// Do a deep copy and create and return the copy.
  ///
  /// # Errors
  /// Returns an error if [`check_references`](Self::check_references) fails on
  /// the copy because a missile target or planet primary references a name
  /// that no longer exists in the source. This signals an inconsistent
  /// `Entities` state — [`Self::remove`] is responsible for keeping these
  /// references intact when removing ships or planets.
  pub fn deep_copy(&self) -> Result<Self, String> {
    let mut entities = Entities::new();
    self.deep_copy_into(&mut entities)?;
    Ok(entities)
  }

  /// Do a deep copy from one `Entities` to another.
  ///
  /// # Errors
  /// Returns an error if `check_references` fails on the destination. Prior
  /// to this guard the code unwrapped here and a single dangling reference
  /// would take down the whole tokio worker (and cascade through
  /// `main.rs::try_send` to crash the container). Callers in the wire
  /// path should propagate the error into a `ResponseMsg::Error` instead
  /// of letting it bubble up.
  pub fn deep_copy_into(&self, dest: &mut Self) -> Result<(), String> {
    dest.ships.clone_from(&self.ships);
    dest.missiles.clone_from(&self.missiles);
    dest.planets.clone_from(&self.planets);
    dest.reserves.clone_from(&self.reserves);
    dest.next_missile_id = self.next_missile_id;
    dest.actions.clone_from(&self.actions);
    dest.round = self.round;
    // The scenario's own details travel with it: a game started from a file
    // used to lose them, and with them its round limit, which is what the
    // round counter and a held post's win both read.
    dest.metadata.clone_from(&self.metadata);
    dest.filename.clone_from(&self.filename);
    dest.departed.clone_from(&self.departed);
    dest.launchers.clone_from(&self.launchers);
    dest.former_disguises.clone_from(&self.former_disguises);

    // Drop anything whose target has left play before checking references. The
    // live state should never contain an orphan, but if it does, failing here
    // makes every request for entities fail with it: the client stops getting
    // updates entirely and sits on stale state, still showing ships that are
    // gone. Losing a missile is a far better outcome than losing the session.
    // Scenario *files* are still validated strictly, in `parse_bytes_...`.
    dest.prune_orphaned_missiles();
    dest.check_references()
  }

  /// Copies the ships in play, as they are now.
  ///
  /// # Returns
  /// The copies, by name.
  pub(crate) fn ship_deep_copy(&self) -> BTreeMap<String, Ship> {
    self.ships.clone()
  }

  /// Load a scenario file.  A scenario file is just a JSON encoding of a set of entities.
  /// After loading the file, the references between entities are checked and the gravity wells are reset.
  /// # Arguments
  /// * `file_name` - The name of the file to load.
  ///
  /// # Errors
  /// Returns an error if the file cannot be read or the file cannot be parsed (e.g. bad JSON)
  #[cfg(test)]
  pub async fn load_from_file(file_name: &str) -> Result<Self, Box<dyn std::error::Error>> {
    Self::load_from_file_with_ship_templates(file_name, get_ship_templates_snapshot()).await
  }

  /// Parse a scenario from in-memory bytes using the global ship-template
  /// snapshot. Caller provides the path-or-basename for diagnostics and so
  /// the loaded `Entities` can be stamped with its filename.
  ///
  /// Splitting this out from `load_from_file` lets the scenario watcher
  /// salvage `metadata.owner` from a file whose full parse failed — it
  /// reads the bytes once and tries both attempts.
  ///
  /// # Errors
  /// Returns an error if the JSON cannot be parsed (e.g. an unknown
  /// design name or malformed body), or if it names a planet or ship it does not have.
  pub fn load_from_bytes(scenario_contents: &[u8], file_name: &str) -> Result<Self, Box<dyn std::error::Error>> {
    Self::parse_bytes_with_ship_templates(scenario_contents, file_name, get_ship_templates_snapshot())
  }

  /// Load a scenario file using the provided ship-template snapshot.
  ///
  /// This ensures all ships deserialized from the scenario point at the same
  /// template snapshot that the caller intends to associate with the scenario.
  ///
  /// # Errors
  /// Returns an error if the file cannot be read or the file cannot be parsed (e.g. bad JSON)
  pub async fn load_from_file_with_ship_templates(
    file_name: &str, ship_templates: Arc<HashMap<String, Arc<ShipDesignTemplate>>>,
  ) -> Result<Self, Box<dyn std::error::Error>> {
    event!(target: LOG_FILE_USE, Level::INFO, file_name, use = "Load scenario.");

    let scenario_contents = read_local_or_cloud_file(file_name).await?;
    Self::parse_bytes_with_ship_templates(&scenario_contents, file_name, ship_templates)
  }

  fn parse_bytes_with_ship_templates(
    scenario_contents: &[u8], file_name: &str, ship_templates: Arc<HashMap<String, Arc<ShipDesignTemplate>>>,
  ) -> Result<Self, Box<dyn std::error::Error>> {
    let mut entities: Entities =
      with_ship_templates_for_deserialization(ship_templates, || serde_json::from_slice(scenario_contents))?;

    // Stamp the basename of the scenario file we loaded from. `file_name` may
    // be a full path ("./scenarios/sol.json" or "gs://bucket/sol.json") — we
    // only want the basename so the save dialog defaults match the picker.
    entities.filename = file_name.rsplit('/').next().unwrap_or(file_name).to_string();

    entities.check_references()?;
    if let Some(name) = entities.clashing_disguise() {
      return Err(format!("A ship is disguised as {name}, a name something else in the scenario has.").into());
    }

    // Fix all the initial current values in the ship based on the design.
    // This does limit our ability to load wounded ships into a scenario.  If we need
    // that we can add it later.
    for ship in entities.ships.values_mut() {
      ship.fixup_current_values();
    }
    for ship in &mut entities.reserves {
      ship.fixup_current_values();
    }

    #[cfg(not(coverage))]
    for ship in entities.ships.values() {
      debug!("Loaded entity {:?}", ship);
    }

    #[cfg(not(coverage))]
    for planet in entities.planets.values() {
      debug!("Loaded entity {:?}", planet);
    }

    #[cfg(not(coverage))]
    for missile in entities.missiles.values() {
      debug!("Loaded entity {:?}", missile);
    }
    Ok(entities)
  }

  /// Serialize this `Entities` value into the on-disk scenario JSON format.
  ///
  /// The wire-level [`Serialize`] impl (used by `EntityResponse` over the WebSocket)
  /// intentionally omits `metadata` and `actions`, since neither is meaningful to a
  /// connected client. Scenario files on disk include `metadata` and follow the
  /// shape `{ metadata, ships, planets, missiles? }` — this helper emits exactly
  /// that, with empty arrays elided.
  ///
  /// # Errors
  /// Returns a `serde_json::Error` if any contained ship/missile/planet fails to serialize.
  pub fn to_scenario_file_json(&self) -> Result<Vec<u8>, serde_json::Error> {
    #[derive(Serialize)]
    struct ScenarioFile<'a> {
      metadata: &'a MetaData,
      #[serde(skip_serializing_if = "Vec::is_empty")]
      ships: Vec<crate::ship::Ship>,
      #[serde(skip_serializing_if = "Vec::is_empty")]
      planets: Vec<Planet>,
      #[serde(skip_serializing_if = "Vec::is_empty")]
      missiles: Vec<Missile>,
    }

    // Every ship at the top level, the craft aboard a carrier marked `aboard`
    // rather than nested, so a file reads the same way whoever wrote it.
    let mut ships: Vec<Ship> = self
      .ships
      .values()
      .flat_map(|s| {
        let mut carrier = s.clone();
        let name = carrier.get_name().to_string();
        let craft: Vec<Ship> = std::mem::take(&mut carrier.embarked)
          .into_iter()
          .map(|mut craft| {
            craft.aboard = Some(name.clone());
            craft
          })
          .collect();
        std::iter::once(carrier).chain(craft)
      })
      .chain(self.reserves.iter().cloned())
      .collect();
    let mut planets: Vec<_> = self.planets.values().cloned().collect();
    let mut missiles: Vec<_> = self.missiles.values().cloned().collect();
    // Stable ordering matches the existing wire-level Serialize impl, so file diffs are clean.
    ships.sort_by(|a, b| a.get_name().cmp(b.get_name()));
    planets.sort_by(|a, b| a.get_name().cmp(b.get_name()));
    missiles.sort_by(|a, b| a.get_name().cmp(b.get_name()));

    let payload = ScenarioFile {
      metadata: &self.metadata,
      ships,
      planets,
      missiles,
    };
    serde_json::to_vec_pretty(&payload)
  }

  /// Add a ship to the entities.
  ///
  /// # Arguments
  /// * `name` - The name of the ship.
  /// * `position` - The position of the ship.
  /// * `velocity` - The velocity of the ship.
  /// * `design` - The design of the ship.
  /// * `crew` - The crew of the ship.
  /// * `weapons` - The ship's armament.  `None` means it uses its design's weapons.
  pub fn add_ship(
    &mut self, name: String, position: Vec3, velocity: Vec3, design: &Arc<ShipDesignTemplate>, crew: Option<Crew>,
    weapons: Option<Vec<Weapon>>,
  ) {
    let Some(ship) = self.ships.get_mut(&name) else {
      // Create a new ship and add it to the ship table
      let ship = Ship::new(name.clone(), position, velocity, design, crew, weapons);
      self.ships.insert(name, ship);
      return;
    };

    let armament_changed = {
      // If the ship already exists, then just update appropriate values.
      ship.set_position(position);
      ship.set_velocity(velocity);
      // A ship pointed at a different design is a different ship, so its
      // current values come from the new design rather than being carried over.
      // `fixup_current_values` only ever raises them, so without this a swap to
      // a smaller hull kept the larger one's hull, thrust and sensors.
      let design_changed = ship.design.name != design.name;
      ship.design = design.clone();
      // `None` means the scenario named no crew, so the design's stands -- the
      // same rule the load path uses. Only an explicit crew replaces it.
      if let Some(crew) = crew {
        ship.set_crew(crew);
      }
      // Owned because `set_weapons` is about to replace what `weapons()` borrows.
      let before = ship.weapons().to_vec();
      // Set the armament before the fixup so `active_weapons` is sized to it.
      ship.set_weapons(weapons);
      if design_changed {
        ship.reset_current_values_to_design();
      } else {
        ship.fixup_current_values();
      }
      let changed = ship.weapons() != before;
      // The loads belong to the mounts that were there before, so a launcher
      // fitted where a laser was would otherwise start empty.
      if changed {
        ship.stock(ship.full_stock());
      }
      changed
    };

    // Queued actions address weapons by index, so re-arming a ship leaves any
    // of its queued fire orders pointing at a different weapon — or past the
    // end of the list.  Editing armament mid-turn should be rare (this is a
    // design-phase dialog), but the stale ids are silently wrong when it
    // happens, so drop them.
    if armament_changed {
      self.clear_weapon_actions(&name);
    }
  }

  /// Whether a `tons`-ton craft called `name` could go aboard `carrier` now:
  /// a carrier on the plot, not herself, with a berth her size free.
  ///
  /// # Errors
  /// Returns the reason she cannot.
  pub fn berth_check(&self, name: &str, carrier: &str, tons: u32) -> Result<(), String> {
    if name == carrier {
      return Err(format!("{name} cannot be aboard herself."));
    }
    let host = self
      .ships
      .get(carrier)
      .ok_or_else(|| format!("There is no ship named {carrier} to be aboard."))?;
    if !host.is_carrier() {
      return Err(format!("{carrier} has no docking space or hangar."));
    }
    if !host.has_berth_for(tons) {
      return Err(format!("{carrier} has no free berth for a {tons}-ton craft."));
    }
    Ok(())
  }

  /// Take the ship named `name` off the plot and into a berth of `carrier`,
  /// as a scenario's `aboard` does at load. She is refused a carrier that is
  /// not on the plot, is herself, has no berth her size free, or is no
  /// carrier at all, and stays where she is.
  ///
  /// # Errors
  /// Returns an error if the ship or carrier is unknown or the berth is not there.
  pub fn embark_ship(&mut self, name: &str, carrier: &str) -> Result<(), String> {
    let tons = self
      .ships
      .get(name)
      .ok_or_else(|| format!("There is no ship named {name}."))?
      .design
      .displacement;
    self.berth_check(name, carrier, tons)?;
    let craft = self
      .ships
      .remove(name)
      .ok_or_else(|| format!("There is no ship named {name}."))?;
    self.actions.retain(|(owner, _)| owner != name);
    // `berth_check` found the carrier, and that she is not the craft just removed.
    let host = self
      .ships
      .get_mut(carrier)
      .ok_or_else(|| format!("There is no ship named {carrier}."))?;
    host.embark(craft);
    Ok(())
  }

  /// Drop every queued fire, point-defense and reload order for a weapon its
  /// ship doesn't have. Orders come from clients and outlast changes to the
  /// ships, so this runs before a round reads weapons by index. A craft
  /// aboard a carrier keeps her orders, because she may launch this round.
  pub fn drop_orders_without_weapons(&mut self) {
    let ships = &self.ships;
    for (owner, actions) in &mut self.actions {
      let mounts = ships
        .get(owner)
        .or_else(|| ships.values().find_map(|carrier| carrier.craft_aboard(owner)))
        .map_or(0, |ship| ship.weapons().len());
      actions.retain(|action| match action {
        ShipAction::FireAction { weapon_id, .. }
        | ShipAction::PointDefenseAction { weapon_id, .. }
        | ShipAction::DeleteFireAction { weapon_id }
        | ShipAction::ReloadAction { weapon_id, .. }
        | ShipAction::DeleteReloadAction { weapon_id } => *weapon_id < mounts,
        ShipAction::JamMissiles { .. }
        | ShipAction::BreakSensorLock { .. }
        | ShipAction::SensorLock { .. }
        | ShipAction::JamComms { .. }
        | ShipAction::Jump { .. }
        | ShipAction::OverloadDrive { .. }
        | ShipAction::OverloadPlant { .. }
        | ShipAction::Repair { .. }
        | ShipAction::ComputerRepair { .. }
        | ShipAction::DeleteComputerRepair { .. }
        | ShipAction::SetPower { .. }
        | ShipAction::LeadershipCheck { .. }
        | ShipAction::ReviveWatch { .. }
        | ShipAction::Launch { .. }
        | ShipAction::Land { .. }
        | ShipAction::ClearLand
        | ShipAction::ClearSensorAction { .. }
        | ShipAction::ClearEngineerAction { .. }
        | ShipAction::ClearLeadershipCheck
        | ShipAction::ClearActions => true,
      });
    }
  }

  /// Drop every queued action that addresses a weapon on `ship_name`.
  ///
  /// That is the ship's own fire, point-defense and reload orders, plus any boost a
  /// captain queued against one of its weapons — those live under the
  /// *captain's* ship, so every action list has to be swept, not just this
  /// ship's.  Non-weapon actions (pilot, sensor, engineer) are untouched.
  fn clear_weapon_actions(&mut self, ship_name: &str) {
    for (owner, actions) in &mut self.actions {
      actions.retain_mut(|action| match action {
        ShipAction::FireAction { .. }
        | ShipAction::PointDefenseAction { .. }
        | ShipAction::DeleteFireAction { .. }
        | ShipAction::ReloadAction { .. }
        | ShipAction::DeleteReloadAction { .. } => owner != ship_name,
        ShipAction::LeadershipCheck { boosts } => {
          boosts.retain(|boost| {
            !matches!(boost,
            BoostTarget::Fire { ship, .. } | BoostTarget::PointDefense { ship, .. } if ship == ship_name)
          });
          !boosts.is_empty()
        }
        _ => true,
      });
    }
    // A ship with nothing left queued should not linger as an empty entry.
    self.actions.retain(|(_, actions)| !actions.is_empty());
  }

  /// Add a planet to the entities.
  ///
  /// # Arguments
  /// * `name` - The name of the planet.
  /// * `position` - The position of the planet.
  /// * `color` - The color of the planet.
  /// * `primary` - The name of the primary planet.  If None, the planet is a star.
  /// * `radius` - The radius of the planet.
  /// * `mass` - The mass of the planet.
  ///
  /// # Errors
  /// Returns an error if the primary planet is not found, or is the planet itself.
  #[allow(clippy::too_many_arguments)]
  pub fn add_planet(
    &mut self, name: String, position: Vec3, color: String, primary: Option<String>, radius: f64, mass: f64,
    visual_effects: Vec<PlanetVisualEffect>,
  ) -> Result<(), String> {
    debug!(
      "Add planet {} with position {:?},  color {:?}, primary {}, radius {:?}, mass {:?}, ",
      name,
      position,
      color,
      primary.as_ref().unwrap_or(&String::from("None")),
      radius,
      mass
    );

    if let Some(primary_name) = &primary {
      if self.orbits(primary_name, &name) {
        return Err(format!(
          "Planet {name} cannot orbit {primary_name}, which is or orbits {name} itself."
        ));
      }
    }

    let primary = primary
      .map(|primary_name| {
        self
          .planets
          .get(&primary_name)
          .ok_or_else(|| format!("Primary planet {primary_name} not found for planet {name}."))
      })
      .transpose()?;

    let mut planet = Planet::new(name.clone(), position, color, radius, mass, primary);
    planet.visual_effects = visual_effects;

    debug!("Added planet with fixed gravity wells {:?}", planet);
    self.planets.insert(name, planet);

    Ok(())
  }

  /// Whether one planet is another, or goes round it: directly, or through the
  /// primaries between them.
  ///
  /// # Arguments
  /// * `planet` - The planet whose primaries are followed.
  /// * `around` - The planet to look for among them.
  ///
  /// # Returns
  /// `true` if `around` is `planet` or any primary above it.
  fn orbits(&self, planet: &str, around: &str) -> bool {
    // Counting the planets ends the walk on a file whose primaries already loop.
    std::iter::successors(Some(planet), |name| self.planets.get(*name)?.primary.as_deref())
      .take(self.planets.len() + 1)
      .any(|name| name == around)
  }

  /// Rename a ship or planet in place, preserving the underlying entity
  /// and what refers to it by name. Missile renames are not supported.
  ///
  /// On a planet rename, any other planet whose `primary` field points at
  /// the old name is also updated so the parent-child chain stays
  /// consistent.
  ///
  /// # Errors
  ///
  /// Returns `Err` if:
  /// * `new_name` is empty after trimming,
  /// * `new_name` is already in use by any ship, planet, or missile,
  /// * `current` does not match any ship or planet,
  /// * `current` matches a missile (rename not supported for missiles).
  ///
  /// Renaming an entity to its current name is a no-op and returns `Ok`.
  pub fn rename(&mut self, current: &str, new_name: &str) -> Result<String, String> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
      return Err("New name cannot be empty.".to_string());
    }
    if current == trimmed {
      return Ok(format!("Entity {current} renamed (no change)."));
    }
    if self.name_in_use(trimmed, Some(current)) {
      return Err(format!("Name '{trimmed}' is already in use."));
    }
    if let Some(reserve) = self.reserves.iter_mut().find(|ship| ship.get_name() == current) {
      // Out of play, so nobody holds a contact or a lock on her to follow.
      reserve.set_name(trimmed.to_string());
      return Ok(format!("Renamed ship {current} to {trimmed}."));
    }
    if let Some(mut ship) = self.ships.remove(current) {
      ship.set_name(trimmed.to_string());
      self.ships.insert(trimmed.to_string(), ship);
      // Everyone tracking the old name has to follow it, or the rename
      // silently drops their contact and sensor lock.
      self.rename_ship_references(current, trimmed);
      self.forget_disguises_in_play();
      return Ok(format!("Renamed ship {current} to {trimmed}."));
    }
    if let Some(mut planet) = self.planets.remove(current) {
      planet.set_name(trimmed.to_string());
      self.planets.insert(trimmed.to_string(), planet);
      // Re-parent any planets that referenced the old name.
      for other in self.planets.values_mut() {
        if other.primary.as_deref() == Some(current) {
          other.primary = Some(trimmed.to_string());
        }
      }
      return Ok(format!("Renamed planet {current} to {trimmed}."));
    }
    if self.missiles.contains_key(current) {
      return Err(format!("Cannot rename missile {current}."));
    }
    Err(format!("Entity {current} not found."))
  }

  /// Whether `name` is a ship held in reserve.
  #[must_use]
  pub fn is_reserve(&self, name: &str) -> bool {
    self.reserves.iter().any(|ship| ship.get_name() == name)
  }

  /// Bring a reserve into play, now, where she was put and moving as she was.
  ///
  /// # Errors
  /// Returns an error if no reserve has that name, or a ship in play has
  /// taken it since.
  pub fn release_reserve(&mut self, name: &str) -> Result<String, String> {
    let index = self
      .reserves
      .iter()
      .position(|ship| ship.get_name() == name)
      .ok_or_else(|| format!("No ship named {name} is held in reserve."))?;
    if self.ships.contains_key(name) {
      return Err(format!("A ship named {name} is already in play."));
    }
    let mut ship = self.reserves.remove(index);
    ship.reserve = false;
    let team = ship.team;
    self.ships.insert(name.to_string(), ship);
    // She joins her side under its standing orders, like any ship added to it.
    if team.is_some() {
      self.take_up_fleet_orders(name);
    }
    Ok(format!("{name} released into play."))
  }

  /// Take a ship out of play and hold her in reserve: the builder's switch.
  ///
  /// # Errors
  /// Returns an error if no ship in play has that name.
  pub fn hold_in_reserve(&mut self, name: &str) -> Result<String, String> {
    let mut ship = self
      .ships
      .remove(name)
      .ok_or_else(|| format!("No ship named {name} is in play."))?;
    ship.reserve = true;
    self.reserves.push(ship);
    self.reserves.sort_by(|a, b| a.get_name().cmp(b.get_name()));
    // Nothing aims at, tracks or is queued for a ship out of play.
    self.prune_orphaned_missiles();
    self.prune_ship_references();
    self.actions.retain(|(ship, _)| ship != name);
    Ok(format!("{name} is held in reserve."))
  }

  /// Launch a salvo of `count` standard missiles from a ship at a ship: see
  /// [`Entities::launch_salvo`].
  ///
  /// # Arguments
  /// * `source` - The ship that is launching the missile.
  /// * `target` - The ship that is the target of the missile.
  /// * `weapon` - The launching mount, with only the guns that fired.
  /// * `count` - How many missiles fly in the salvo.
  ///
  /// # Errors
  /// Returns an error if either ship is not found.
  pub fn launch_missile(&mut self, source: &str, target: &str, weapon: Weapon, count: u16) -> Result<(), String> {
    self.launch_salvo(source, target, weapon, count, Warhead::Standard)
  }

  /// Launch a salvo of `count` missiles from a ship at a ship.
  ///
  /// The salvo is one entity: it flies one path and is resolved missile by
  /// missile when it arrives.
  ///
  /// # Arguments
  /// * `source` - The ship that is launching the missile.
  /// * `target` - The ship that is the target of the missile.
  /// * `weapon` - The launching mount, with only the guns that fired.
  /// * `count` - How many missiles fly in the salvo.
  /// * `warhead` - The type of missile or torpedo they are.
  ///
  /// # Errors
  /// Returns an error if the source ship is not found.
  /// Returns an error if the target ship is not found.
  pub fn launch_salvo(
    &mut self, source: &str, target: &str, weapon: Weapon, count: u16, warhead: Warhead,
  ) -> Result<(), String> {
    // Could use a random number generator here for the name but that makes tests flakey (random)
    // So this counter used to distinguish missiles between the same source and target
    let id = self.next_missile_id;
    self.next_missile_id += 1;

    let name = format!("{source}::{target}::{id:X}");
    let source_ship = self
      .ships
      .get(source)
      .ok_or_else(|| format!("Missile source {source} not found for missile {name}."))?;
    let target_ship = self
      .ships
      .get(target)
      .ok_or_else(|| format!("Target {target} not found for missile {name}."))?;
    let direction = (target_ship.get_position() - source_ship.get_position()).normalize();
    let offset = 10000.0 * direction;

    let position = source_ship.get_position() + offset;
    let velocity = source_ship.get_velocity();

    let entity = Missile::new(
      name.clone(),
      source.to_string(),
      target_ship,
      position,
      velocity,
      crate::missile::DEFAULT_BURN,
      weapon,
      count,
      warhead,
    );

    debug!("(Entities.launch_missile) Added missile {}", &name);
    self.missiles.insert(name, entity);
    Ok(())
  }

  /// Add a ship as a player asks, or change one that is there already, in play
  /// or held in reserve.
  ///
  /// # Arguments
  /// * `ship` - The ship. What it leaves out stays as it is, or as a new ship
  ///   of its design has it.
  /// * `design` - The design it names.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if the ship is past the limits in [`crate::limits`], its
  /// armament is illegal, or it can't go aboard the carrier or into reserve.
  pub fn place_ship(&mut self, ship: AddShipMsg, design: &Arc<ShipDesignTemplate>) -> Result<String, String> {
    check_vector("The ship's distance from the origin", ship.position, MAX_DISTANCE)?;
    check_vector("The ship's speed", ship.velocity, MAX_SPEED)?;
    if let Some(weapons) = &ship.weapons {
      check_weapons(weapons)?;
      check_mounts(weapons)?;
      // A spinal is sized against the hull it is fitted to.
      if let Some(problem) = spinal_problems(weapons, design.displacement, design.tl).first() {
        return Err(problem.clone());
      }
    }

    if let Some(magazine) = &ship.magazine {
      check_magazine(magazine)?;
    }

    if ship.reserve == Some(true) && ship.aboard.is_some() {
      return Err(format!("{} cannot be both held in reserve and aboard a carrier.", ship.name));
    }

    let name = ship.name.clone();
    if self.disguise_named(&name) && !self.ships.contains_key(&name) && !self.is_reserve(&name) {
      return Err(format!("Name '{name}' is already in use."));
    }
    // A berth is checked before anything changes, so a refusal leaves a new
    // ship off the plot and a reserve in reserve.
    if let Some(carrier) = &ship.aboard {
      self.berth_check(&name, carrier, design.displacement)?;
    }
    // A reserve being edited comes onto the plot for the edit, so every change
    // below applies to her as to any ship, and goes back unless told otherwise.
    let was_reserve = match self.reserves.iter().position(|held| held.get_name() == name) {
      Some(index) => {
        let mut held = self.reserves.remove(index);
        held.reserve = false;
        self.ships.insert(name.clone(), held);
        true
      }
      None => false,
    };
    self.add_ship(ship.name, ship.position, ship.velocity, design, ship.crew, ship.weapons);
    self.forget_disguises_in_play();
    if let (Some(magazine), Some(added)) = (ship.magazine, self.ships.get_mut(&name)) {
      added.stock(magazine);
    }

    // Applied after creation, as `add_ship` already takes six arguments. Absent leaves the normal running state a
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
      if let Some(added) = self.ships.get_mut(&name) {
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
      self.take_up_fleet_orders(&name);
    }

    // Last, so she goes aboard with everything above already set.
    if let Some(carrier) = &ship.aboard {
      self.embark_ship(&name, carrier)?;
    }

    // A reserve sent aboard a carrier is no longer a reserve.
    if ship.aboard.is_none() && ship.reserve.unwrap_or(was_reserve) {
      self.hold_in_reserve(&name)?;
    }

    Ok("Add ship action executed".to_string())
  }

  /// Add a planet as a player asks, or change one that is there already.
  ///
  /// # Arguments
  /// * `planet` - The planet.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if the planet it orbits cannot be found, if it is past
  /// the limits in [`crate::limits`], or if its radius or mass makes no sense.
  pub fn place_planet(&mut self, planet: AddPlanetMsg) -> Result<String, String> {
    check_vector("The planet's distance from the origin", planet.position, MAX_DISTANCE)?;
    check_value("The planet's radius", planet.radius, MAX_PLANET_RADIUS)?;
    check_value("The planet's mass", planet.mass, MAX_PLANET_MASS)?;
    if planet.radius <= 0.0 || planet.mass < 0.0 {
      return Err("A planet needs a radius above zero, and its mass can't be below zero.".to_string());
    }
    if self.planets.len() >= MAX_PLANETS && !self.planets.contains_key(&planet.name) {
      return Err(format!("A game can't have more than {MAX_PLANETS} planets."));
    }
    if self.disguise_named(&planet.name) {
      return Err(format!("Name '{}' is already in use.", planet.name));
    }
    self.add_planet(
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

  /// Remove a ship, planet or missile, in play or held in reserve, with
  /// whatever would be left naming it.
  ///
  /// Removing a ship also drops any missile flying at her, and any contact or
  /// lock on her: they would name a ship that is gone, which makes every later
  /// copy of the world fail.
  ///
  /// # Arguments
  /// * `name` - What to remove.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if nothing has that name, or it is a planet that another
  /// one orbits. The player must first remove that one or give it a new
  /// primary, as taking its primary away unasked would leave a moon adrift.
  pub fn remove(&mut self, name: &str) -> Result<String, String> {
    let removed = if self.planets.contains_key(name) {
      let child = self
        .planets
        .iter()
        .find(|(other, planet)| other.as_str() != name && planet.primary.as_deref() == Some(name));
      if let Some((child, _)) = child {
        let refusal =
          format!("Cannot remove planet {name}: {child} orbits it as primary. Re-parent or remove children first.");
        warn!("{refusal}");
        return Err(refusal);
      }
      self.planets.remove(name).is_some()
    } else if self.ships.contains_key(name) {
      self.note_disguises();
      self.ships.remove(name);
      self.forget_disguises_in_play();
      self.prune_orphaned_missiles();
      self.prune_ship_references();
      true
    } else if self.missiles.remove(name).is_some() {
      true
    } else if let Some(index) = self.reserves.iter().position(|ship| ship.get_name() == name) {
      self.reserves.remove(index);
      true
    } else {
      false
    };

    if removed {
      Ok("Remove action executed".to_string())
    } else {
      warn!("Unable to find entity named {} to remove", name);
      Err(format!("Unable to find entity named {name} to remove"))
    }
  }

  /// Set or clear where the camera starts when the scenario is opened.
  ///
  /// # Arguments
  /// * `view` - Where the camera starts, or `None` to clear it.
  ///
  /// # Returns
  /// A message for the player that says whether the view was set or cleared.
  pub fn set_opening_view(&mut self, view: Option<OpeningView>) -> String {
    self.metadata.camera = view;
    if view.is_some() {
      "Opening view set.".to_string()
    } else {
      "Opening view cleared.".to_string()
    }
  }

  /// Set which side a ship is on. A squadron belongs to its team, so she
  /// leaves hers if the side changes, and takes up her new fleet's orders.
  ///
  /// # Arguments
  /// * `request` - The ship and her team, or no team.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if the ship cannot be found.
  pub fn set_ship_team(&mut self, request: &SetShipTeam) -> Result<String, String> {
    let ship = self
      .ships
      .get_mut(&request.ship_name)
      .ok_or_else(|| format!("Unable to find ship {} to set team for.", request.ship_name))?;

    let changed = ship.team != request.team;
    if changed {
      ship.squadron = None;
      ship.squadron_orders = None;
    }
    ship.team = request.team;
    if changed {
      self.take_up_fleet_orders(&request.ship_name);
    }
    info!(
      "(Entities.set_ship_team) {} is now on team {:?}.",
      request.ship_name, request.team
    );
    Ok("Set ship team executed".to_string())
  }

  /// Hand a ship to the AI service, or take it back.
  ///
  /// # Arguments
  /// * `request` - The ship and who is to crew her.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if the ship cannot be found.
  pub fn set_ship_controller(&mut self, request: &SetShipController) -> Result<String, String> {
    let ship = self
      .ships
      .get_mut(&request.ship_name)
      .ok_or_else(|| format!("Unable to find ship {} to hand over.", request.ship_name))?;

    ship.controller = request.controller;
    if ship.controller.is_human() {
      ship.ai_report = None;
    }
    info!(
      "(Entities.set_ship_controller) {} is now controlled by {:?}.",
      request.ship_name, request.controller
    );
    Ok("Set ship controller executed".to_string())
  }

  /// Record what the AI crewing a ship reports. Only an AI-crewed ship has a
  /// report to give: one for a human ship is refused.
  ///
  /// # Arguments
  /// * `request` - The ship and the report, or `None` to clear it.
  ///
  /// # Returns
  /// A message for whoever sent the report.
  ///
  /// # Errors
  /// Returns an error if the ship does not exist or is not AI-crewed.
  pub fn set_ai_report(&mut self, request: &SetAiReport) -> Result<String, String> {
    let ship = self
      .ships
      .get_mut(&request.ship_name)
      .ok_or_else(|| format!("Unable to find ship {} to report on.", request.ship_name))?;
    if ship.controller.is_human() && request.report.is_some() {
      return Err(format!("{} is not AI-crewed.", request.ship_name));
    }
    ship.ai_report.clone_from(&request.report);
    Ok("AI report recorded".to_string())
  }

  /// Give a ship the flight plan a player asks for, once it is checked.
  ///
  /// # Arguments
  /// * `plan_msg` - The ship and the plan.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if the plan is one the ship can't fly (its acceleration
  /// is too high, for instance), has too many operations, is not safe, or lands
  /// where she can't.
  pub fn set_plan(&mut self, plan_msg: &SetPlanMsg) -> Result<String, String> {
    if plan_msg.plan.operations().len() > MAX_PLAN_OPERATIONS {
      return Err(format!(
        "A flight plan can't have more than {MAX_PLAN_OPERATIONS} burns and falls."
      ));
    }
    // A plan that sets her down must be one she can make: only some ships
    // can land, and only on a planet.
    if let Some(body) = plan_msg.plan.lands_on() {
      self.check_can_land(&plan_msg.name, body)?;
    }
    self.check_plan_is_safe(&plan_msg.name, &plan_msg.plan)?;
    self.set_flight_plan(&plan_msg.name, &plan_msg.plan)?;
    Ok("Set acceleration action executed".to_string())
  }

  /// Queue orders for the coming round. Orders for one ship may come from
  /// several players, so they join what is queued already.
  ///
  /// # Arguments
  /// * `actions` - The new orders, listed by ship.
  ///
  /// # Returns
  /// A message for the player who sent the orders.
  ///
  /// # Errors
  /// Returns an error, having added none of them, if there are more than
  /// [`crate::limits`] allows.
  pub fn merge_actions(&mut self, actions: ShipActionMsg) -> Result<String, String> {
    debug!("(Entities.merge_actions) Merging actions: {:?}", actions);
    check_action_count(&self.actions, &actions)?;
    merge(self, actions);
    debug!("(Entities.merge_actions) Resulting actions after merge: {:?}", self.actions);
    Ok("Actions added.".to_string())
  }

  /// Start or stop one of a ship's software packages.
  ///
  /// Free, and effective at once: the rules put no combat cost on what the
  /// computer chooses to run. Bandwidth is the only thing that can refuse it.
  ///
  /// # Arguments
  /// * `msg` - The ship, the package, and whether to run it.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if the ship is unknown, the package is not installed,
  /// or there is not enough Bandwidth left to run it.
  pub fn set_software_running(&mut self, msg: &SetSoftwareRunning) -> Result<String, String> {
    let ship = self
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

  /// Set what a ship's pilot does besides flying: dodging, assisting the
  /// gunners, and switching off the safeties.
  ///
  /// # Arguments
  /// * `request` - The ship and what to change. What it leaves out stays.
  ///
  /// # Returns
  /// A message for the player.
  ///
  /// # Errors
  /// Returns an error if the ship cannot be found or has not the thrust.
  pub fn set_pilot_actions(&mut self, request: &SetPilotActions) -> Result<String, String> {
    let ship = self
      .ships
      .get_mut(&request.ship_name)
      .ok_or("Unable to find ship to set agility for.".to_string())?;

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

  /// Set whether a ship runs its active sensors, transmits, and hands off
  /// what it detects.
  ///
  /// # Arguments
  /// * `request` - The ship and what to change. What it leaves out stays.
  ///
  /// # Returns
  /// A message for the player, which warns them if the ship's sensor locks
  /// will drop.
  ///
  /// # Errors
  /// Returns an error if the ship cannot be found.
  pub fn set_ship_emissions(&mut self, request: &SetShipEmissions) -> Result<String, String> {
    let ship = self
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
      "(Entities.set_ship_emissions) {} now has active sensors {}, transmitting {}, hand-off {}.",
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

  /// Set the flight plan.
  ///
  /// # Returns
  /// `Ok(())` if the flight plan was set successfully.
  ///
  /// # Arguments
  /// * `name` - The name of the ship to set the flight plan for.
  /// * `plan` - The flight plan to set.
  ///
  /// # Errors
  /// Returns an error if the ship is not found.
  pub fn set_flight_plan(&mut self, name: &str, plan: &FlightPlan) -> Result<(), String> {
    if let Some(entity) = self.ships.get_mut(name) {
      entity.set_flight_plan(plan)
    } else {
      Err(format!("Could not set acceleration for non-existent entity {name}"))
    }
  }

  /// Process all fire actions and turn them into either missile launches or attacks.
  ///
  /// # Arguments
  /// * `fire_actions` - The fire actions to process.
  /// * `ship_snapshot` - A snapshot of all ships state at the start of the round.  Having this snapshot avoid trying to lookup
  ///   a ship that was destroyed earlier in the round.
  /// * `rng` - The random number generator to use.
  ///
  /// # Returns
  /// A list of all the effects resulting from the fire actions.
  #[allow(clippy::too_many_lines)]
  pub fn fire_actions(
    &mut self, fire_actions: &[(String, Vec<ShipAction>)], point_defense_actions: &[(String, Vec<ShipAction>)],
    reloading: &HashMap<String, Vec<usize>>, ship_snapshot: &BTreeMap<String, Ship>, boost_map: &BoostMap,
    rng: &mut dyn RngCore,
  ) -> Vec<EffectMsg> {
    // Nothing fires without fire control: not the guns, not point defence, not
    // sand. Judged on the snapshot, since everyone fires at once.
    let fire_control = |name: &String| {
      ship_snapshot
        .get(name)
        .is_none_or(|ship| ship.station_working(BridgeStation::FireControl))
    };
    // One message per ship, in name order so seeded runs read the same.
    let grounded: std::collections::BTreeSet<&String> = fire_actions
      .iter()
      .chain(point_defense_actions)
      .filter(|(name, actions)| !actions.is_empty() && !fire_control(name))
      .map(|(name, _)| name)
      .collect();
    let mut battery_effects: Vec<EffectMsg> = grounded
      .into_iter()
      .map(|name| {
        EffectMsg::about(
          name,
          MessageCategory::Critical,
          "%s cannot fire: its fire control station is out.".to_string(),
        )
      })
      .collect();
    let fire_actions: Vec<_> = fire_actions.iter().filter(|(name, _)| fire_control(name)).cloned().collect();
    let (fire_actions, mut blocked) = self.drop_fire_through_planets(fire_actions, ship_snapshot);
    battery_effects.append(&mut blocked);
    let point_defense_actions: Vec<_> = point_defense_actions
      .iter()
      .filter(|(name, _)| fire_control(name))
      .cloned()
      .collect();
    let point_defense_actions = point_defense_actions.as_slice();

    // Create a snapshot of all the sand capabilities of each ship.
    let mut sand_counts = create_sand_counts(ship_snapshot, point_defense_actions, reloading);

    // Point-defence batteries are automatic: they need no action, no gunner and
    // no decision, so every ship that has one gets a pool whether or not its
    // crew queued anything.  That is why this is a separate pass over all ships
    // rather than part of the loop above.
    //
    // The map is in name order, so the same seed gives every ship the same rolls.
    for (name, ship) in &mut self.ships {
      // Screens are rolled in the same pass and for the same reason: they are
      // per-round, need no queued action, and every ship that has one gets them.
      let screens = roll_screen_pool(ship, rng);
      ship.set_screen_pool(screens);

      let pools = if ship.station_working(BridgeStation::FireControl) {
        roll_battery_pool(ship, rng)
      } else {
        InterceptPools::default()
      };
      // A set rather than an add: this pass runs first, covers every ship, and
      // so is also what clears any value left over from the previous round.
      ship.set_point_defense_pool(pools.batteries);
      ship.bomb_pumped_penalty = pools.bomb_pumped_penalty;
      ship.set_repulsor_pool(pools.repulsors);
      let pool = pools.total();
      if pool > 0 {
        debug!("(Entities.fire_actions) {name}'s point defence batteries and repulsors will stop {pool} missile(s).");
        let what = match (pools.batteries > 0, pools.repulsors > 0) {
          (true, true) => "point defence batteries and repulsors",
          (false, true) => "repulsors",
          _ => "point defence batteries",
        };
        battery_effects.push(EffectMsg::about(
          name,
          MessageCategory::Info,
          format!("%s's {what} will intercept up to {pool} missile(s) this round."),
        ));
      }
    }

    // From our list of point defense actions, go into each ship and build up a proper list of usable point defense actions.
    // These then get used and cleared in `Entities::update_all` after all missiles have been updated.
    for (defender, actions) in point_defense_actions {
      let Some(ship) = self.ships.get_mut(defender) else {
        warn!(
          "(Entities.fire_actions) Cannot find attacker {} for point defense actions.",
          defender
        );
        continue;
      };

      // Point Defence software lets a ship shoot down what is coming at
      // somebody else: "may use point defence batteries and the Point
      // Defence (gunner) reaction to defend any ship within Close range",
      // and /2 "increases this range to Short" (High Guard p. 75). Orders
      // naming another ship are split out and resolved against it.
      let (for_others, for_self): (Vec<ShipAction>, Vec<ShipAction>) = actions.iter().cloned().partition(|action| {
        matches!(
          action,
          ShipAction::PointDefenseAction {
            protecting: Some(_),
            ..
          }
        )
      });

      let tallies = build_point_defense_tallies(ship, &for_self, boost_map, defender);

      // Every gunner makes one check per round and their Effects add up
      // (Core Rulebook p. 171), so roll the whole list now rather than one
      // weapon per incoming missile.  Nothing pairs a gunner with a particular
      // missile, so there is no reason to hold any of them back.
      let checks = roll_point_defense_checks(&tallies, rng);
      let pool: u32 = checks.iter().map(|check| check.removed).sum();
      battery_effects.extend(point_defense_messages(&checks, defender, None));
      debug!("(Entities.fire_actions) {defender}'s gunners contribute {pool} point(s) of point defence this round.");
      ship.add_point_defense_pool(pool);
      ship.bomb_pumped_penalty += bomb_pumped_penalty(&checks);
      ship.set_point_defense_list(tallies);

      // Everything aimed at protecting a neighbour, grouped so each escort
      // rolls its guns once.
      let reach = ship.running_level(SoftwareKind::PointDefence);
      let here = ship.get_position();
      let mut by_ward: BTreeMap<String, Vec<ShipAction>> = BTreeMap::new();
      for action in for_others {
        if let ShipAction::PointDefenseAction {
          protecting: Some(ward), ..
        } = &action
        {
          by_ward.entry(ward.clone()).or_default().push(action.clone());
        }
      }
      for (ward, ward_actions) in by_ward {
        let Some(reach) = reach else {
          battery_effects.push(EffectMsg::about(
            defender,
            MessageCategory::Attack,
            "%s has no Point Defence software and cannot cover %t.".to_string(),
          ));
          continue;
        };
        let Some(ward_ship) = self.ships.get(&ward) else {
          warn!("(Entities.fire_actions) {defender} cannot cover unknown ship {ward}.");
          continue;
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let distance = (ward_ship.get_position() - here).magnitude() as u32;
        let band = find_range_band(distance);
        // The book says Close for /1 and Short for /2, and Callisto has no
        // Close band -- Adjacent and Close collapse into Short here. Keeping
        // the step rather than the labels: /1 covers Short, /2 one band
        // further. See FAQ.md.
        let limit = if reach >= 2 { Range::Medium } else { Range::Short };
        if band > limit {
          battery_effects.push(EffectMsg::about(
            defender,
            MessageCategory::Attack,
            format!("{defender} cannot cover {ward} at {band} range: Point Defence/{reach} reaches {limit}."),
          ));
          continue;
        }

        let Some(covering) = self.ships.get(defender) else {
          continue;
        };
        let tallies = build_point_defense_tallies(covering, &ward_actions, boost_map, defender);
        let checks = roll_point_defense_checks(&tallies, rng);
        let pool: u32 = checks.iter().map(|check| check.removed).sum();
        battery_effects.extend(point_defense_messages(&checks, defender, Some(&ward)));
        if pool > 0 {
          if let Some(ward_ship) = self.ships.get_mut(&ward) {
            ward_ship.add_point_defense_pool(pool);
            ward_ship.bomb_pumped_penalty += bomb_pumped_penalty(&checks);
          }
          battery_effects.push(EffectMsg::about(
            defender,
            MessageCategory::Attack,
            format!("{defender} covers {ward}: up to {pool} missile(s) intercepted on its behalf."),
          ));
        }
      }
    }

    // Every attacker fires before any hit a screen could meet lands, so each
    // defender's screens can be angled at the round's hits (`land_fire`).
    let fire = fire_actions
      .iter()
      .flat_map(|(attacker, actions)| {
        let Some(attack_ship) = ship_snapshot.get(attacker) else {
          warn!("Cannot find attacker {} for fire actions.", attacker);
          return vec![];
        };

        let (missiles, fire) =
          aim_fire_actions(attack_ship, &mut self.ships, &mut sand_counts, actions, boost_map, rng);
        // Debit the mount for what actually left the rails. The snapshot
        // the fire actions worked from capped the salvo; this is where the
        // live ship pays for it.
        if let Some(ship) = self.ships.get_mut(attacker) {
          for missile in &missiles {
            let kind = if missile.weapon.has_kind(crate::ship::WeaponType::Torpedo) {
              crate::ship::WeaponType::Torpedo
            } else {
              crate::ship::WeaponType::Missile
            };
            if let Some(load) = ship
              .loaded
              .get_mut(missile.mount)
              .and_then(|load| load.count_mut(kind, missile.warhead))
            {
              *load = load.saturating_sub(u32::from(missile.count));
            }
          }
        }
        for missile in missiles {
          let kind = missile.weapon.primary_kind();
          let launched =
            self.launch_salvo(&missile.source, &missile.target, missile.weapon, missile.count, missile.warhead);
          if let Err(msg) = launched {
            warn!("Could not launch missile: {}", msg);
          } else if let Some(target) = self.ships.get_mut(&missile.target) {
            target.missile_tally(&missile.source, kind, missile.warhead, 0).launched += u32::from(missile.count);
          }
        }
        fire
      })
      .collect::<Vec<Fire>>();
    battery_effects.extend(land_fire(fire, &mut self.ships, rng));

    // What sand the direct fire left can meet the bomb-pumped torpedoes that
    // arrive this round, if its mount is still up.
    for (name, ship) in &mut self.ships {
      let mut clouds = sand_counts.remove(name).unwrap_or_default();
      clouds.retain(|cloud| ship.active_weapons.get(cloud.mount).copied().unwrap_or(false));
      ship.sand_left = clouds;
    }
    battery_effects
  }

  /// The nearest point to `from` clear of every body's 100-diameter limit,
  /// with [`JUMP_SHADOW_MARGIN`] to spare, or `from` itself if she is clear
  /// already: where a ship must be to jump. A limit inside another's (a
  /// moon's in its planet's) is cleared too, the widest first.
  #[must_use]
  pub fn jump_shadow(&self, from: Vec3) -> Vec3 {
    let limits: Vec<(Vec3, f64)> = self
      .planets
      .values()
      .map(|planet| (planet.get_position(), planet.radius * 200.0))
      .collect();
    let mut at = from;
    // Each push clears one limit; a few more than there are bodies settles it.
    for _ in 0..=limits.len() * 2 {
      let Some(&(centre, limit)) = limits
        .iter()
        .filter(|(centre, limit)| (at - centre).magnitude() <= *limit)
        .max_by(|a, b| a.1.total_cmp(&b.1))
      else {
        return at;
      };
      let out = at - centre;
      let away = if out.magnitude() > 1.0 {
        out.normalize()
      } else {
        Vec3::unit_x()
      };
      at = centre + away * limit * JUMP_SHADOW_MARGIN;
    }
    at
  }

  /// Check which ships are jump enabled.  This is done at the end of each round.  It is done
  /// by checking if the ship is more than 100 diameters (200 radii) away from every planet.
  pub fn check_jump_enabled(&mut self) {
    // Check which ships are jump enabled.
    for ship in self.ships.values_mut() {
      // Is every planet more than 100 diameters (200 radii) away?
      let can_jump = self
        .planets
        .values()
        .all(|planet| (ship.get_position() - planet.get_position()).magnitude() > planet.radius * 200.0);

      // If ship can jump, note it in entities.
      if !can_jump || ship.current_jump == 0 {
        debug!("(Entity.check_jump_enabled) Ship {} is NOT jump enabled.", ship.get_name());
        continue;
      }

      ship.enable_jump();
      debug!("(Entity.check_jump_enabled) Ship {} jump enabled.", ship.get_name());
    }
  }

  /// Update all entities.  This is typically done at the end of a round to advance a turn.
  /// It returns all the effects resulting from the actions of the update.  This happens after `fire_actions`
  /// so all missiles should already be launched and will get to move here.  Update in the order:
  /// 1. Planets
  /// 2. Missiles
  /// 3. Ships
  ///
  /// # Arguments
  /// * `ship_snapshot` - A snapshot of the ships at the start of the round.  This is used to ensure that
  ///   any damage applied is simultaneous.  The snapshot is worked off of and real damage or other effects
  ///   are applied to the actual entities.
  /// * `rng` - A random number generator.
  ///
  /// # Panics
  /// Panics if a missile or ship reports an update that its kind cannot have.
  #[allow(clippy::too_many_lines)]
  pub fn update_all(
    &mut self, ship_snapshot: &BTreeMap<String, Ship>, boost_map: &BoostMap, rng: &mut dyn RngCore,
  ) -> Vec<EffectMsg> {
    move_planets(&mut self.planets);

    // The bodies as the round starts, for the ships to fly among: the
    // planets have just been moved to where the round ends.
    let bodies: Vec<Body> = self
      .planets
      .values()
      .map(|planet| Body::at_turn_start(planet, &|name| self.planets.get(name), DELTA_TIME_F64))
      .collect();

    for missile in self.missiles.values() {
      if let Some(source) = ship_snapshot.get(&missile.source) {
        self.launchers.insert(
          missile.source.clone(),
          Launcher {
            design: Arc::clone(&source.design),
            team: source.team,
          },
        );
      }
    }

    let mut cleanup_missile_list = Vec::<String>::new();
    // Missiles each ship's point defence stops, by the ship, the kind of
    // weapon and the rounds since launch: reported as one line apiece after
    // the pass, not one a missile, whose names say nothing.
    let mut intercepted = std::collections::BTreeMap::<(String, String, u32), u32>::new();

    // Creating this sorted list is necessary ONLY to ensure unit tests run consistently
    // If it ends up being slow we should take it out.
    let mut sorted_missiles = self.missiles.values_mut().collect::<Vec<_>>();
    sorted_missiles.sort_by(|a, b| a.get_name().cmp(b.get_name()));

    // Now update all (remaining) missiles.
    let mut effects = sorted_missiles
      .into_iter()
      .filter_map(|missile| {
        let from = missile.get_position();
        // Read before it moves, which uses a round of propellant.
        let rounds_ago = missile.rounds_since_launch();
        // A target that has left play cannot be flown at, so the missile is spent.
        let update = match self.ships.get(&missile.target) {
          Some(target) => missile.update(target),
          None => Some(UpdateAction::ExhaustedMissile {
            name: missile.get_name().to_string(),
          }),
        };
        // A planet or moon in the way takes the missile (see `cover`): where
        // it was headed this turn is the ship it reached, or where it flew to.
        let headed = match &update {
          Some(UpdateAction::ShipImpact { ship, .. }) => {
            self.ships.get(ship).map_or_else(|| missile.get_position(), Entity::get_position)
          }
          _ => missile.get_position(),
        };
        if let Some((body, at)) = cover::hits_on_the_way(&bodies, from, headed, DELTA_TIME_F64) {
          cleanup_missile_list.push(missile.get_name().to_string());
          let what = missile.kind_name();
          return Some(vec![
            EffectMsg::ExhaustedMissile { position: at },
            EffectMsg::about(
              &missile.source,
              MessageCategory::Attack,
              format!(
                "%s's {what} hit {} and never reached %t.{}",
                body.name,
                launch_note(1, rounds_ago)
              ),
            )
            .at(&missile.target),
          ]);
        }
        let missile_name = missile.get_name();
        let missile_pos = missile.get_position();
        // Captured before the match, whose arm shadows `missile` with its name.
        let launcher = missile.weapon.clone();
        let count = missile.count;
        let in_flight = &*missile;

        // We use UpdateAction vs just returning the effect so that the call to attack() stays at this level rather
        // than being embedded in the missile update code.  Also enables elimination of missiles.
        match update? {
          UpdateAction::ShipImpact { ship: target_name, missile } => {
            // Resolve the impact as an attack by the weapon that launched this
            // object, so a torpedo does a torpedo's 6D rather than a missile's 4D.
            debug!("(Entity.update_all) Missile impact on {} by missile {}.", target_name, missile);
            if let Some(target) = self.ships.get_mut(&target_name) {
              let stand_in;
              let missile_source = if let Some(source) = ship_snapshot.get(&in_flight.source) {
                source
              } else {
                stand_in = Launcher::stand_in(self.launchers.get(&in_flight.source), in_flight);
                &stand_in
              };
              let kind = launcher.primary_kind();
              let warhead = in_flight.warhead;
              let smart_missile_bonus = warhead.smart_dm(kind, missile_source.design.tl, target.design.tl);

              debug!(
                "(Entity.update_all) Missile {} impacted target {} with smart missile bonus {} (attacker TL {}, target TL {}).",
                missile,
                target_name,
                smart_missile_bonus,
                missile_source.design.tl,
                target.design.tl
              );

              // Point defence drains its pool missile by missile, whichever
              // salvo they came in: the pool is the ship's for the round,
              // not a gunner's against one salvo. A torpedo costs two points
              // where a missile costs one, so a ship's point defence stops
              // half as many of them.
              // Repulsors, which are not point defence, deflect a torpedo
              // for one point (see `Ship::take_interception`).
              let stopped = (0..count)
                .take_while(|_| target.take_interception(kind, warhead))
                .count();
              let stopped = u16::try_from(stopped).unwrap_or(count);
              let through = count - stopped;
              cleanup_missile_list.push(missile.clone());

              let mut effects = Vec::new();
              if stopped > 0 {
                debug!(
                  "(Entity.update_all) {stopped} of {count} in salvo {} destroyed by point defense by {}.",
                  missile, target_name
                );
                let what = in_flight.kind_name();
                *intercepted.entry((target_name.clone(), what, rounds_ago)).or_default() += u32::from(stopped);
                target.note_intercepted(missile_source.get_name(), u32::from(stopped));
                effects.push(EffectMsg::ExhaustedMissile { position: target.get_position() });
              }
              if through > 0 {
                // The rest get through point defence, and each rolls its own
                // attack: a launched object resolves as the gun that threw it.
                let Some(firing) = launcher.firing_default() else {
                  warn!("(Entity.update_all) Missile {missile} has no launching gun.");
                  return None;
                };
                let firing = Firing {
                  warhead: Some(warhead),
                  ..firing
                };
                // A bomb-pumped torpedo attacks as a laser does, so sand works
                // against it (High Guard p. 41).
                let sand = if warhead == Warhead::BombPumped {
                  let mut clouds = std::mem::take(&mut target.sand_left);
                  let (sand, mut said) =
                    meet_with_sand(missile_source.get_name(), target, through, &mut clouds, rng);
                  target.sand_left = clouds;
                  effects.append(&mut said);
                  sand
                } else {
                  vec![]
                };
                // A salvo of one reads as a lone missile always has.
                let title = (count > 1).then(|| {
                  let what = in_flight.kind_name();
                  if stopped > 0 {
                    format!("{what} salvo ({count}, {stopped} shot down)")
                  } else {
                    format!("{what} salvo ({count})")
                  }
                });
                let hits_by =
                  |ship: &Ship| ship.taken.get(missile_source.get_name()).map_or(0, |taken| taken.hits);
                let hits_before = hits_by(target);
                let mut said = volley(
                  HitMods {
                    smart: smart_missile_bonus,
                    ..HitMods::default()
                  },
                  &sand,
                  missile_source,
                  target,
                  &firing,
                  through,
                  title.as_deref(),
                  // Missiles cannot do called shots.
                  None,
                  boost_map,
                  rng,
                );
                // The volley's first line is the attack itself.
                let note = launch_note(u32::from(count), rounds_ago);
                if let Some(EffectMsg::Message { content, .. }) =
                  said.iter_mut().find(|effect| matches!(effect, EffectMsg::Message { .. }))
                {
                  content.push_str(&note);
                }
                effects.append(&mut said);
                let hits = hits_by(target) - hits_before;
                if hits > 0 {
                  target
                    .missile_tally(missile_source.get_name(), kind, warhead, rounds_ago)
                    .hits += hits;
                }
              }
              Some(effects)
            } else {
              warn!("Cannot find target {} for missile. It may have been destroyed.", target_name);
              debug!(
                "(Entity.update_all) Missile {} exhausted at position {:?}.",
                missile, missile_pos
              );
              cleanup_missile_list.push(missile);
              Some(vec![EffectMsg::ExhaustedMissile { position: missile_pos }])
            }
          }
          UpdateAction::ExhaustedMissile { name } => {
            assert_eq!(name, missile_name);
            debug!("(Entity.update_all) Removing missile {}", name);
            cleanup_missile_list.push(name.clone());
            Some(vec![EffectMsg::ExhaustedMissile { position: missile_pos }])
          }
          update @ (UpdateAction::ShipDestroyed | UpdateAction::ShipCrashed { .. }) => {
            panic!("(Entity.update_all) Unexpected {update:?} during missile updates.")
          }
        }
      })
      .flatten()
      .collect::<Vec<_>>();

    effects.extend(intercepted.into_iter().map(|((ship, what, rounds_ago), count)| {
      EffectMsg::about(
        &ship,
        MessageCategory::Damage,
        format!(
          "{count} {what}{} destroyed by %s's point defence.{}",
          if count == 1 { "" } else { "s" },
          launch_note(count, rounds_ago)
        ),
      )
    }));

    // Ships whose plans have come to setting down are set down, if they
    // have been brought to a stop just above the ground.
    effects.extend(self.set_down(&bodies));
    // The flight computers look ahead before anyone flies, and take the helm
    // of any ship about to fly into a planet.
    effects.extend(self.guard_ships(&bodies));

    let mut cleanup_ships_list = Vec::<String>::new();

    effects.append(
      &mut self
        .ships
        .values_mut()
        .filter_map(|ship| {
          let update = ship.update_among(&bodies);
          // Missile attacks are done by this point so clear this up for the next round.
          ship.clear_point_defense();
          let name = ship.get_name();
          let pos = ship.get_position();

          match update? {
            update @ (UpdateAction::ShipDestroyed | UpdateAction::ShipCrashed { .. }) => {
              debug!("(Entity.update_all) Ship {} destroyed at position {:?}.", name, pos);
              cleanup_ships_list.push(name.to_string());
              let lost = match update {
                UpdateAction::ShipCrashed { body } => format!("%s crashed into {body}."),
                _ => "%s destroyed.".to_string(),
              };
              let mut effects = vec![
                EffectMsg::ShipDestroyed { position: pos },
                EffectMsg::about(name, MessageCategory::Destruction, lost),
              ];
              // The carrier's loss is her craft's loss: everything in her
              // berths goes with her.
              effects.extend(ship.embarked.iter().map(|craft| {
                EffectMsg::about(
                  craft.get_name(),
                  MessageCategory::Destruction,
                  "%s destroyed in her berth aboard %t.".to_string(),
                )
                .at(name)
              }));
              Some(effects)
            }
            update => panic!("(Entity.update_all) Unexpected update {update:?} during ship updates."),
          }
        })
        .flatten()
        .collect::<Vec<_>>(),
    );

    for name in &cleanup_missile_list {
      debug!("(Entity.update_all) Removing missile {}", name);
      self.missiles.remove(name);
    }

    self.jumped.clear();
    self.wrecks = cleanup_ships_list
      .iter()
      .filter_map(|name| {
        debug!("(Entity.update_all) Removing ship {}", name);
        self.ships.remove(name)
      })
      .collect();
    if !cleanup_ships_list.is_empty() {
      self.prune_ship_references();
      // Anything still flying at a ship that just died has nothing to hit.
      effects.append(&mut self.prune_orphaned_missiles());
    }

    // Update which ships are jump enabled
    self.check_jump_enabled();
    effects
  }

  /// Do all sensor actions.  These activities are done before any combat in a round
  /// as they impact combat in that round (remove missiles, etc).
  ///
  /// # Arguments
  /// * `actions` - The actions to perform, already reduced to just the sensor actions.
  /// * `rng` - The random number generator to use.
  ///
  /// # Returns
  /// A list of all the effects resulting from the sensor actions.
  ///
  /// # Panics
  /// Panics if a ship named in `actions`, or one she acts on, is not in play.
  #[allow(clippy::too_many_lines)]
  pub fn sensor_actions(
    &mut self, actions: &[(String, Vec<ShipAction>)], boost_map: &BoostMap, rng: &mut dyn RngCore,
  ) -> Vec<EffectMsg> {
    // First build a table that, for each ship, notes all the ships that have senor locks on it (i.e. we're reversing
    // the structure).  That is for any ship name (entry), provide a list of every ship that has a sensor lock on the entry.
    // We do this once, up front, to avoid rebuilding on each ShipAction::BreakSensorLock action.
    let mut reverse_sensor_locks = HashMap::<String, Vec<String>>::new();
    for ship in self.ships.values() {
      for sensor_lock in &ship.sensor_locks {
        reverse_sensor_locks
          .entry(sensor_lock.clone())
          .or_default()
          .push(ship.get_name().to_string());
      }
    }

    let mut effects = Vec::<EffectMsg>::new();

    for (ship_name, actions) in actions {
      if actions.is_empty() {
        continue;
      }
      if let Some(effect) = self.station_down_effect(ship_name, BridgeStation::Sensors, "take sensor actions") {
        effects.push(effect);
        continue;
      }
      // A suite with no power finds nothing and locks onto nothing.
      if !self.ships.get(ship_name).unwrap().sensors_powered() {
        effects.push(EffectMsg::about(
          ship_name,
          MessageCategory::Detection,
          "%s's sensors have no power.".to_string(),
        ));
        continue;
      }
      // One action per operator: a ship with two of them can jam with one and
      // lock with the other. A second action from the same operator is the
      // client asking for more than the crew has hands for.
      let mut worked = HashSet::<usize>::new();
      // Process the actions for each ship.
      for action in actions {
        if let Some(operator) = sensor_operator_of(action) {
          if !worked.insert(operator) {
            warn!("(Entity.do_sensor_actions) {ship_name}'s operator #{operator} already acted; skipping {action:?}.");
            continue;
          }
        }
        let operator = sensor_operator_of(action).unwrap_or(0);
        let boost = boost_for_sensor(boost_map, ship_name, operator);
        effects.append(&mut match action {
          // Not a sensor action; handled with the engineers' orders.
          ShipAction::ComputerRepair { .. } | ShipAction::DeleteComputerRepair { .. } => continue,
          ShipAction::JamMissiles { .. } => self.jam_missiles(ship_name, operator, boost, rng),
          ShipAction::BreakSensorLock { target, .. } => {
            self.break_sensor_lock(ship_name, target, operator, &reverse_sensor_locks, boost, rng)
          }

          ShipAction::SensorLock { target, .. } => {
            if !self.ships.contains_key(target) {
              warn!("(Entity.do_sensor_actions) Cannot find target {} for sensor lock.", target);
              continue;
            }
            // A lock is deliberate, continuous illumination, which a ship
            // running dark is by definition not doing. High Guard p. 77:
            // pinpointing a ship "requires the use of active sensors".
            if !self.has_active_sensors(ship_name) {
              effects.push(
                EffectMsg::about(
                  ship_name,
                  MessageCategory::Detection,
                  "%s is running dark and cannot lock onto %t.".to_string(),
                )
                .at(target),
              );
              continue;
            }
            if !self.has_contact(ship_name, target) {
              effects.push(no_contact_effect(ship_name, target, "lock onto"));
              continue;
            }
            self.sensor_lock(ship_name, target, operator, boost, rng)
          }
          ShipAction::JamComms { target, .. } => {
            if !self.ships.contains_key(target) {
              warn!("(Entity.do_sensor_actions) Cannot find target {} for jamming comms.", target);
              continue;
            }
            if !self.has_contact(ship_name, target) {
              effects.push(no_contact_effect(ship_name, target, "jam"));
              continue;
            }
            self.jam_comms(ship_name, target, operator, boost, rng)
          }
          ShipAction::PointDefenseAction { .. }
          | ShipAction::FireAction { .. }
          | ShipAction::DeleteFireAction { .. }
          | ShipAction::ReloadAction { .. }
          | ShipAction::DeleteReloadAction { .. }
          | ShipAction::Jump { .. }
          | ShipAction::OverloadDrive { .. }
          | ShipAction::OverloadPlant { .. }
          | ShipAction::Repair { .. }
          | ShipAction::SetPower { .. }
          | ShipAction::LeadershipCheck { .. }
          | ShipAction::ReviveWatch { .. }
          | ShipAction::Launch { .. }
          | ShipAction::Land { .. }
          | ShipAction::ClearLand
          | ShipAction::ClearSensorAction { .. }
          | ShipAction::ClearEngineerAction { .. }
          | ShipAction::ClearLeadershipCheck
          | ShipAction::ClearActions => {
            error!("(Entity.do_sensor_actions) Unexpected sensor action {action:?}");
            Vec::default()
          }
        });
      }
    }
    effects
  }

  /// DM applied to a sensor check made by `observer_name` against `target_name`.
  ///
  /// Covers both the tech-level difference and the target's stealth; see
  /// `rules_tables::detection_modifiers` for how High Guard separates them.
  fn sensor_detection_modifiers(&self, observer_name: &str, target_name: &str) -> i16 {
    let observer = self.ships.get(observer_name).unwrap();
    let target = self.ships.get(target_name).unwrap();

    detection_modifiers(observer.design.tl, target.design.tl, target.stealth())
  }

  // Quality modifiers are the level of sensors as well as skill of the crew.
  // A ship with several operators uses whichever one is on the station this
  // round; one with a single operator has no choice to make and uses them.
  //
  // The crew's own DM -- losses and radiation -- rides with the skill, as it
  // does on every check the crew makes.
  fn sensor_quality_modifiers(&self, ship_name: &str, operator: usize) -> i16 {
    let ship = self.ships.get(ship_name).unwrap();
    let skill = ship.get_crew().get_sensors_at(operator);
    SENSOR_QUALITY_MOD[ship.current_sensors as usize] + i16::from(skill) + ship.crew_dm()
  }

  fn sensor_lock(
    &mut self, ship_name: &String, target: &str, operator: usize, boost: i16, rng: &mut dyn RngCore,
  ) -> Vec<EffectMsg> {
    // First check if there is already a sensor lock and if so just return.
    if self
      .ships
      .get(ship_name)
      .is_some_and(|ship| ship.sensor_locks.contains(&target.to_string()))
    {
      return Vec::default();
    }

    // Check if sensor lock is achieved.
    let roll = roll_dice(2, rng);
    let dm =
      self.sensor_quality_modifiers(ship_name, operator) + self.sensor_detection_modifiers(ship_name, target) + boost;
    let check = i16::from(roll) + dm - 8;

    if check > 0 {
      // If there is sensor lock, record it.
      // The unwrap after the get is safe as if the ship didn't exist the `continue` up
      // above would have triggered.
      self.ships.get_mut(ship_name).unwrap().sensor_locks.push(target.to_string());
      vec![sensor_check_effect(
        ship_name,
        "attempts a sensor lock on",
        Some(target),
        roll,
        dm,
        8,
        "lock established",
      )]
    } else {
      vec![sensor_check_effect(
        ship_name,
        "attempts a sensor lock on",
        Some(target),
        roll,
        dm,
        8,
        "no lock",
      )]
    }
  }

  /// The Electronic Warfare program's DM, for the checks it applies to.
  ///
  /// "All electronic warfare actions ... performed from the ship gain a DM to
  /// their Electronics (sensors) checks equal to the Electronic Warfare
  /// package's score" (High Guard p. 74). The Core Rulebook's electronic
  /// warfare actions are jamming an enemy's comms and breaking a sensor lock
  /// (p. 160), and jamming an incoming salvo is one too -- Broad Spectrum EW
  /// is described as performing exactly that action automatically. Acquiring
  /// a lock is a sensor check rather than electronic warfare, and gets
  /// nothing from this.
  fn electronic_warfare_mod(&self, ship_name: &str) -> i16 {
    self
      .ships
      .get(ship_name)
      .and_then(|ship| ship.running_level(SoftwareKind::ElectronicWarfare))
      .map_or(0, i16::from)
  }

  fn jam_comms(
    &mut self, ship_name: &String, target: &str, operator: usize, boost: i16, rng: &mut dyn RngCore,
  ) -> Vec<EffectMsg> {
    // Rolled jammer-first, then target, to consume the seeded stream in the
    // order this always did.
    let roll = roll_dice(2, rng);
    let dm = self.sensor_quality_modifiers(ship_name, operator)
      + countermeasures_mod(self.ships.get(ship_name).unwrap().design.countermeasures)
      + self.electronic_warfare_mod(ship_name)
      + boost;
    let other_roll = roll_dice(2, rng);
    let other_dm = self.sensor_quality_modifiers(target, usize::MAX)
      + countermeasures_mod(self.ships.get(target).unwrap().design.countermeasures);
    let check = i16::from(roll) + dm - i16::from(other_roll) - other_dm;

    if check >= 0 {
      // Jamming stops communication, and a sensor hand-off is communication:
      // for the rest of the round this ship can neither share its contacts with
      // its team nor receive theirs.
      if let Some(target_ship) = self.ships.get_mut(target) {
        target_ship.comms_jammed = true;
      }
      vec![opposed_check_effect(
        ship_name,
        "jams comms on",
        target,
        (roll, dm),
        (other_roll, other_dm),
        "comms jammed",
      )]
    } else {
      vec![opposed_check_effect(
        ship_name,
        "jams comms on",
        target,
        (roll, dm),
        (other_roll, other_dm),
        "jamming failed",
      )]
    }
  }
  /// Broad Spectrum EW: the computer jams for itself.
  ///
  /// The package "continuously scans for hostile missile launches and
  /// automatically sends disruptive signals ... A single electronic warfare
  /// action (with no crew skill DM applied) is automatically performed
  /// against any and all enemy salvoes" (High Guard p. 74). So it is the
  /// jamming action a sensop would have taken, without the sensop and
  /// without their skill -- and since "each salvo can still only be
  /// subjected to one electronic warfare action", a ship whose operator
  /// already jammed this round gains nothing from it.
  pub fn broad_spectrum_pass(&mut self, already_jammed: &HashSet<String>, rng: &mut dyn RngCore) -> Vec<EffectMsg> {
    let candidates: Vec<String> = self
      .ships
      .iter()
      .filter(|(name, ship)| {
        !already_jammed.contains(*name)
          && ship.running_level(SoftwareKind::BroadSpectrumEw).is_some()
          && ship.sensors_powered()
      })
      .map(|(name, _)| name.clone())
      .collect();

    // Only ships with something inbound: the program is always scanning, but
    // there is nothing to report when nothing was launched at them.
    let under_fire: Vec<String> = candidates
      .into_iter()
      .filter(|name| self.missiles.values().any(|m| m.target == *name))
      .collect();

    let mut effects = Vec::new();
    for name in under_fire {
      effects.append(&mut self.jam_missiles_check(&name, None, 0, rng));
    }
    effects
  }

  fn jam_missiles(&mut self, ship_name: &String, operator: usize, boost: i16, rng: &mut dyn RngCore) -> Vec<EffectMsg> {
    let mut effects = self.jam_missiles_check(ship_name, Some(operator), boost, rng);
    effects.append(&mut self.jam_extra_stations(ship_name, operator, rng));
    effects
  }

  /// The other sensor stations a big ship has on duty, "one on-duty sensor
  /// operator for every full 7,500 tons" (High Guard p. 34), each jamming
  /// a different salvo. The sensop's own action covered the first; these go
  /// automatically to the largest other salvoes still inbound, at the same
  /// skill and without the captain's inspire, one station to a salvo and
  /// never more stations than salvoes.
  fn jam_extra_stations(&mut self, ship_name: &String, operator: usize, rng: &mut dyn RngCore) -> Vec<EffectMsg> {
    let stations = {
      let ship = self.ships.get(ship_name).unwrap();
      jam_operators(ship.design.displacement)
    };
    if stations <= 1 {
      return vec![];
    }
    // Largest first; by name among equals, so a seeded run is repeatable.
    let mut salvoes = self
      .missiles
      .iter()
      .filter(|(_, missile)| missile.target == *ship_name)
      .map(|(missile_name, missile)| (missile_name.clone(), missile.count))
      .collect::<Vec<_>>();
    salvoes.sort_unstable_by(|(a_name, a_count), (b_name, b_count)| b_count.cmp(a_count).then(a_name.cmp(b_name)));
    // The first station took its pick across every salvo; the rest are
    // one to a salvo, so there are never more jams than salvoes inbound.
    let extra = usize::from(stations - 1).min(salvoes.len().saturating_sub(1));
    if extra == 0 {
      return vec![];
    }
    let dm = self.jam_dm(ship_name, Some(operator), 0);
    let mut effects = Vec::new();
    for (station, salvo) in salvoes.into_iter().take(extra).enumerate() {
      let dice = roll_dice(2, rng);
      let check = i16::from(dice) + dm - 10;
      let what = format!("jams salvo {} from sensor station {}", salvo.0, station + 2);
      if check >= 0 {
        effects.push(sensor_check_effect(
          ship_name,
          &what,
          None,
          dice,
          dm,
          10,
          &format!("effect {check}"),
        ));
        #[allow(clippy::cast_sign_loss)]
        let num_missiles = (check as usize).max(1);
        effects.append(&mut self.jam_salvoes(ship_name, &[salvo], num_missiles, rng));
      } else {
        effects.push(sensor_check_effect(ship_name, &what, None, dice, dm, 10, "jamming failed"));
      }
    }
    effects
  }

  /// The DM on a jamming check: the suite and the operator's skill (the
  /// suite alone when the program is jamming), countermeasures, electronic
  /// warfare software and the captain's inspire.
  fn jam_dm(&self, ship_name: &str, operator: Option<usize>, boost: i16) -> i16 {
    let quality = operator.map_or_else(
      || {
        let ship = self.ships.get(ship_name).unwrap();
        SENSOR_QUALITY_MOD[ship.current_sensors as usize]
      },
      |operator| self.sensor_quality_modifiers(ship_name, operator),
    );
    quality
      + countermeasures_mod(self.ships.get(ship_name).unwrap().design.countermeasures)
      + self.electronic_warfare_mod(ship_name)
      + boost
  }

  /// One jamming attempt. `operator` is `None` when the computer is doing it
  /// on its own, which brings no crew skill with it.
  fn jam_missiles_check(
    &mut self, ship_name: &String, operator: Option<usize>, boost: i16, rng: &mut dyn RngCore,
  ) -> Vec<EffectMsg> {
    let mut effects = Vec::<EffectMsg>::new();
    // Every salvo targeting this ship, and how many missiles are in it. In
    // name order, so a seeded run picks the same missiles every time.
    let mut targeting_salvoes = self
      .missiles
      .iter()
      .filter(|(_, missile)| missile.target == *ship_name)
      .map(|(missile_name, missile)| (missile_name.clone(), missile.count))
      .collect::<Vec<_>>();
    targeting_salvoes.sort_unstable();

    let dice = roll_dice(2, rng);
    // No operator means the program is doing it, and brings no skill of its
    // own -- only the suite's own quality.
    let dm = self.jam_dm(ship_name, operator, boost);
    let check = i16::from(dice) + dm - 10;

    debug!(
      "(Entity.jam_missiles) Missile jamming attempt by {ship_name} rolled {dice}, DM {dm} gives an effect of {check}."
    );

    if check >= 0 {
      effects.append(&mut vec![sensor_check_effect(
        ship_name,
        if operator.is_some() {
          "jams inbound missiles"
        } else {
          "jams inbound missiles automatically (broad spectrum)"
        },
        None,
        dice,
        dm,
        10,
        &format!("effect {check}"),
      )]);
      // Deal with effect needing to allow one missile impact when the roll is made exactly.
      // Cast is safe because from above check >= 0.
      #[allow(clippy::cast_sign_loss)]
      let num_missiles = (check as usize).max(1);
      effects.append(&mut self.jam_salvoes(ship_name, &targeting_salvoes, num_missiles, rng));
    } else {
      // If the EW check failed, just let the users know.
      effects.push(sensor_check_effect(
        ship_name,
        if operator.is_some() {
          "jams inbound missiles"
        } else {
          "jams inbound missiles automatically (broad spectrum)"
        },
        None,
        dice,
        dm,
        10,
        "jamming failed",
      ));
    }
    effects
  }

  /// Destroy `num_missiles` of the missiles in `salvoes`, picked at random
  /// from all of them: jamming acts on any missile coming at the ship, not
  /// on one salvo. A salvo that loses every missile is gone; one that loses
  /// some flies on with the rest. One line per salvo hit.
  fn jam_salvoes(
    &mut self, ship_name: &str, salvoes: &[(String, u16)], num_missiles: usize, rng: &mut dyn RngCore,
  ) -> Vec<EffectMsg> {
    let total: usize = salvoes.iter().map(|(_, count)| usize::from(*count)).sum();
    // Which missiles, numbered across the salvoes in order, then counted
    // back into the salvo each belongs to.
    let mut lost = vec![0u16; salvoes.len()];
    for pick in rand::seq::index::sample(rng, total, num_missiles.min(total)) {
      let mut index = pick;
      for (slot, (_, count)) in salvoes.iter().enumerate() {
        if index < usize::from(*count) {
          lost[slot] += 1;
          break;
        }
        index -= usize::from(*count);
      }
    }

    let mut effects = Vec::new();
    for ((name, count), lost) in salvoes.iter().zip(lost) {
      if lost == 0 {
        continue;
      }
      let Some(salvo) = self.missiles.get_mut(name) else {
        continue;
      };
      let what = salvo.kind_name();
      let rounds_ago = salvo.rounds_since_launch();
      let note = launch_note(u32::from(*count), rounds_ago);
      let line = if *count == 1 {
        format!("Missile {name} destroyed by %s's jamming.{note}")
      } else {
        format!("%s's jamming destroys {lost} of the {count} {what}s in salvo {name}.{note}")
      };
      effects.push(EffectMsg::ExhaustedMissile {
        position: salvo.get_position(),
      });
      effects.push(EffectMsg::about(ship_name, MessageCategory::Destruction, line));
      salvo.count -= lost;
      let empty = salvo.count == 0;
      if let Some(ship) = self.ships.get_mut(ship_name) {
        ship
          .missile_tally(&salvo.source, salvo.weapon.primary_kind(), salvo.warhead, rounds_ago)
          .jammed += u32::from(lost);
      }
      if empty {
        self.missiles.remove(name);
      }
    }
    effects
  }

  fn break_sensor_lock(
    &mut self, ship_name: &String, target: &str, operator: usize, reverse_sensor_locks: &HashMap<String, Vec<String>>,
    boost: i16, rng: &mut dyn RngCore,
  ) -> Vec<EffectMsg> {
    // Check if the target of the BreakSensorLock has a sensor lock on this ship.
    // Get the list of every ship with a sensor lock on current ship; make sure the target of the BreakSensorLock is in that list.
    let valid_lock = reverse_sensor_locks
      .get(ship_name)
      .and_then(|ships_with_locks| ships_with_locks.iter().find(|&s| *s == target));
    if valid_lock.is_some() {
      // Make an opposed check - this ship vs the one with the lock..
      // Rolled breaker-first, then holder, to consume the seeded stream in the
      // order this always did.
      let roll = roll_dice(2, rng);
      let dm = self.sensor_quality_modifiers(ship_name, operator)
        + countermeasures_mod(self.ships.get(ship_name).unwrap().design.countermeasures)
        + self.electronic_warfare_mod(ship_name)
        + boost;
      let other_dm = self.sensor_quality_modifiers(target, usize::MAX)
        // The ship shaking off the lock benefits from ITS OWN stealth, so the
        // observer here is `target` (which holds the lock) and the quarry is
        // `ship_name`. Negating turns the detection penalty into a bonus for
        // the ship breaking free.
        + self.sensor_detection_modifiers(target, ship_name)
        + countermeasures_mod(self.ships.get(target).unwrap().design.countermeasures);
      let other_roll = roll_dice(2, rng);
      let check = i16::from(roll) + dm - other_dm - i16::from(other_roll);
      if check >= 0 {
        self.ships.get_mut(target).unwrap().sensor_locks.retain(|s| s != ship_name);
        vec![opposed_check_effect(
          ship_name,
          "breaks the sensor lock held by",
          target,
          (roll, dm),
          (other_roll, other_dm),
          "lock broken",
        )]
      } else {
        vec![opposed_check_effect(
          ship_name,
          "breaks the sensor lock held by",
          target,
          (roll, dm),
          (other_roll, other_dm),
          "lock holds",
        )]
      }
    } else {
      Vec::default()
    }
  }

  /// Checks that everything named by a planet or missile is in play: the body
  /// a planet goes round, and the ship a missile flies at.
  ///
  /// # Errors
  /// Returns an error naming the first planet or missile whose reference is
  /// to nothing, or a planet that goes round itself, directly or through others.
  pub fn check_references(&self) -> Result<(), String> {
    for (name, planet) in &self.planets {
      let Some(primary) = &planet.primary else {
        continue;
      };
      // Reading a planet's motion follows its primaries to the end, so they must have one.
      if self.orbits(primary, name) {
        return Err(format!(
          "Planet {name} cannot orbit {primary}, which is or orbits {name} itself."
        ));
      }
      if !self.planets.contains_key(primary) {
        return Err(format!("Unable to find entity named {primary} as primary for {name}"));
      }
    }

    for (name, missile) in &self.missiles {
      if !self.ships.contains_key(&missile.target) {
        return Err(format!("Unable to find entity named {} as target for {name}", missile.target));
      }
    }

    Ok(())
  }

  /// Put `ships` in the squadron `squadron` of their team, or take them out of
  /// theirs (`None`). The ships must all be on one team, the name must be
  /// usable, and the squadron may hold at most [`MAX_SQUADRON`] ships
  /// afterwards. Nothing changes if any of that fails.
  ///
  /// # Errors
  /// Returns an error naming what is wrong.
  pub fn set_squadron(&mut self, ships: &[String], squadron: Option<&str>) -> Result<String, String> {
    // A craft aboard a carrier is not on the plot, so she is reached through
    // her carrier: she keeps her team, and takes the squadron she will
    // launch into.
    let (on_plot, aboard): (Vec<&String>, Vec<&String>) = ships.iter().partition(|name| self.ships.contains_key(*name));
    let carriers_of = aboard
      .iter()
      .map(|name| {
        self
          .ships
          .iter()
          .find(|(_, ship)| ship.craft_aboard(name).is_some())
          .map(|(carrier, _)| ((*name).clone(), carrier.clone()))
          .ok_or_else(|| format!("There is no ship named {name}."))
      })
      .collect::<Result<Vec<_>, _>>()?;
    let Some(name) = squadron else {
      for name in &on_plot {
        if let Some(ship) = self.ships.get_mut(*name) {
          ship.squadron = None;
          ship.squadron_orders = None;
        }
      }
      self.set_squadron_aboard(&carriers_of, None, None);
      return Ok(format!("{} ship(s) left their squadron.", ships.len()));
    };
    let name = squadron_name(name)?;
    let teams: Vec<Option<Team>> = on_plot
      .iter()
      .copied()
      .chain(carriers_of.iter().map(|(_, carrier)| carrier))
      .filter_map(|name| self.ships.get(name))
      .map(|ship| ship.team)
      .collect();
    let Some(team) = teams.first().copied() else {
      return Ok("No ships to move.".to_string());
    };
    if teams.iter().any(|other| *other != team) {
      return Err("A squadron's ships must all be on one team.".to_string());
    }
    let in_squadron = |ship: &Ship| ship.team == team && ship.squadron.as_deref() == Some(name);
    let size = self
      .ships
      .iter()
      .map(|(ship_name, ship)| {
        // The craft aboard count towards the squadron they will launch into.
        let aboard = ship
          .embarked
          .iter()
          .filter(|craft| ships.contains(&craft.get_name().to_string()) || in_squadron(craft))
          .count();
        usize::from(ships.contains(ship_name) || in_squadron(ship)) + aboard
      })
      .sum::<usize>();
    if size > MAX_SQUADRON {
      return Err(format!(
        "A squadron holds at most {MAX_SQUADRON} ships; {name} would have {size}."
      ));
    }
    // The squadron's orders, from a ship already in it, for those joining.
    let orders = self
      .ships
      .iter()
      .filter(|(ship_name, _)| !ships.contains(ship_name))
      .map(|(_, ship)| ship)
      .find(|ship| ship.team == team && ship.squadron.as_deref() == Some(name))
      .and_then(|ship| ship.squadron_orders.clone());
    for ship_name in &on_plot {
      let Some(ship) = self.ships.get_mut(*ship_name) else {
        continue;
      };
      if ship.squadron.as_deref() != Some(name) {
        ship.squadron_orders.clone_from(&orders);
      }
      ship.squadron = Some(name.to_string());
    }
    self.set_squadron_aboard(&carriers_of, Some(name), orders.as_deref());
    Ok(format!("{} ship(s) joined {name}.", ships.len()))
  }

  /// Puts craft aboard carriers in a squadron, or takes them out of theirs.
  ///
  /// # Arguments
  /// * `aboard` - Each craft's name, with the name of the carrier she is aboard.
  /// * `squadron` - The squadron she will launch into, or `None` for none.
  /// * `orders` - That squadron's orders.
  fn set_squadron_aboard(&mut self, aboard: &[(String, String)], squadron: Option<&str>, orders: Option<&str>) {
    for (name, carrier) in aboard {
      let craft = self
        .ships
        .get_mut(carrier)
        .and_then(|carrier| carrier.embarked.iter_mut().find(|craft| craft.get_name() == name));
      if let Some(craft) = craft {
        craft.squadron = squadron.map(str::to_string);
        craft.squadron_orders = orders.map(str::to_string);
      }
    }
  }

  /// Rename `team`'s squadron `from` to `to`.
  ///
  /// # Errors
  /// Returns an error if the team has no squadron `from`, `to` is unusable,
  /// or the team already has a squadron `to`.
  pub fn rename_squadron(&mut self, team: Option<Team>, from: &str, to: &str) -> Result<String, String> {
    let to = squadron_name(to)?;
    let in_squadron = |ship: &Ship, name: &str| ship.team == team && ship.squadron.as_deref() == Some(name);
    if !self.ships.values().any(|ship| in_squadron(ship, from)) {
      return Err(format!("There is no squadron named {from}."));
    }
    if to != from && self.ships.values().any(|ship| in_squadron(ship, to)) {
      return Err(format!("There is already a squadron named {to}."));
    }
    for ship in self.ships.values_mut().filter(|ship| in_squadron(ship, from)) {
      ship.squadron = Some(to.to_string());
    }
    Ok(format!("{from} is now {to}."))
  }

  /// Give orders: `ship_name`'s own, her squadron's (to every ship in it), or
  /// her team's fleet's (to every ship on the team). `None` or blank clears
  /// them. The newest order wins: a squadron's replaces its ships' own, and
  /// a fleet's every squadron's and ship's on the team.
  ///
  /// # Errors
  /// Returns an error if there is no such ship, or squadron orders are given
  /// through a ship in no squadron.
  pub fn set_orders(&mut self, ship_name: &str, scope: OrdersScope, orders: Option<&str>) -> Result<String, String> {
    let orders = orders.map(str::trim).filter(|text| !text.is_empty()).map(ToString::to_string);
    let (team, squadron) = {
      let ship = self
        .ships
        .get(ship_name)
        .ok_or_else(|| format!("Unable to find ship {ship_name} to give orders to."))?;
      (ship.team, ship.squadron.clone())
    };
    // The newest order wins: one given to the fleet replaces its squadrons'
    // and ships' own, one given to a squadron its ships'. Withdrawing an
    // order leaves the narrower ones as they are.
    let replacing = orders.is_some();
    let given = match scope {
      OrdersScope::Ship => {
        if let Some(ship) = self.ships.get_mut(ship_name) {
          ship.orders.clone_from(&orders);
        }
        1
      }
      OrdersScope::Squadron => {
        let squadron = squadron.ok_or_else(|| format!("{ship_name} is in no squadron."))?;
        let mut count = 0;
        for ship in self.ships.values_mut() {
          if ship.team == team && ship.squadron.as_deref() == Some(squadron.as_str()) {
            ship.squadron_orders.clone_from(&orders);
            if replacing {
              ship.orders = None;
            }
            count += 1;
          }
        }
        count
      }
      OrdersScope::Fleet => {
        let mut count = 0;
        for ship in self.ships.values_mut() {
          if ship.team == team {
            ship.fleet_orders.clone_from(&orders);
            if replacing {
              ship.squadron_orders = None;
              ship.orders = None;
            }
            count += 1;
          }
        }
        count
      }
    };
    info!("(Entities.set_orders) {scope:?} orders through {ship_name} to {given} ship(s): {orders:?}.");
    Ok(format!("Orders given to {given} ship(s)."))
  }

  /// Give `ship_name` her team's fleet orders, from another ship of the
  /// team: what a ship joining a team takes up.
  pub fn take_up_fleet_orders(&mut self, ship_name: &str) {
    let Some(team) = self.ships.get(ship_name).map(|ship| ship.team) else {
      return;
    };
    let orders = self
      .ships
      .iter()
      .filter(|(name, _)| name.as_str() != ship_name)
      .map(|(_, ship)| ship)
      .find(|ship| ship.team == team)
      .and_then(|ship| ship.fleet_orders.clone());
    if let Some(joining) = self.ships.get_mut(ship_name) {
      joining.fleet_orders = orders;
    }
  }

  /// Give every ship a contact on every other ship that is not stealthed and is
  /// within Distant.
  ///
  /// **Not** the default opening state. Scenarios start with whatever contacts
  /// their file specifies, which is normally none: ships have to find each
  /// other, and the first detection pass runs at the end of the opening round.
  /// This exists so a scenario can be *authored* as already-engaged rather than
  /// as an approach, and for tests that are about something other than
  /// acquisition.
  ///
  /// Stealthed hulls are excluded even here, and nothing is seeded past
  /// Distant, where everything is an undifferentiated blip regardless.
  pub fn establish_initial_contacts(&mut self) {
    // Which ships are loud enough to be taken as already seen. A stealthed hull
    // is not: it has to be found by a detection pass like anything else.
    let mut visible: Vec<(String, Vec3)> = self
      .ships
      .iter()
      .filter(|(_, ship)| ship.stealth().is_none())
      .map(|(name, ship)| (name.clone(), ship.get_position()))
      .collect();
    // Sorted so the wire payload and the test fixtures do not depend on the
    // map's iteration order.
    visible.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, ship) in &mut self.ships {
      let here = ship.get_position();
      ship.contacts = visible
        .iter()
        .filter(|(other, _)| other != name)
        .filter(|(_, there)| {
          // Nothing is in contact across more than Distant, so a scenario that
          // opens with ships that far apart opens with them unaware of each
          // other. They acquire normally once they close.
          #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
          let distance = (*there - here).magnitude() as u32;
          find_range_band(distance) != Range::Distant
        })
        .map(|(other, _)| other.clone())
        .collect();
    }
  }

  /// Whether `observer` currently detects `target`.
  ///
  /// The gate on every action one ship takes against another: an undetected
  /// ship is not there as far as the observer is concerned, so it cannot be
  /// fired at, locked or jammed.
  #[must_use]
  pub fn has_contact(&self, observer: &str, target: &str) -> bool {
    let Some(observer) = self.ships.get(observer) else {
      return false;
    };
    let Some(target) = self.ships.get(target) else {
      return false;
    };
    observer.detects(target)
  }

  /// Drop the sensor locks of every ship running dark, as a round runs. A lock
  /// is active illumination, which a dark ship is not doing; see
  /// `Ship::set_emissions`.
  pub fn drop_locks_of_dark_ships(&mut self) -> Vec<EffectMsg> {
    let mut ships: Vec<(&String, &mut Ship)> = self.ships.iter_mut().collect();
    ships.sort_unstable_by_key(|(name, _)| *name);
    ships
      .into_iter()
      .filter_map(|(name, ship)| {
        if ship.active_sensors || ship.sensor_locks.is_empty() {
          return None;
        }
        ship.sensor_locks.clear();
        Some(EffectMsg::about(
          name,
          MessageCategory::Detection,
          "%s is running dark: its sensor locks are dropped.".to_string(),
        ))
      })
      .collect()
  }

  /// Whether `ship_name` is running its active sensors.
  #[must_use]
  pub fn has_active_sensors(&self, ship_name: &str) -> bool {
    self.ships.get(ship_name).is_some_and(|ship| ship.active_sensors)
  }

  /// Resolve detection for every pair of ships.
  ///
  /// Runs once at the end of each round, after movement, because the trigger
  /// for losing a stealthed ship is the range opening — which needs both the
  /// start-of-round positions (from `ship_snapshot`) and the end-of-round ones.
  /// Placing it here rather than at the top of the round also means a player
  /// sees a new contact before queueing the orders that would use it.
  ///
  /// Each ordered pair gets **at most one roll**: a stealthed ship that shakes
  /// off its pursuer does not then get reacquired by an acquisition roll in the
  /// same round.
  ///
  /// `fired` names the ships that took a fire action this round, which is worth
  /// DM+2 to anyone hunting a stealthed one.
  ///
  /// "Cicada now at Medium range (was Short)", when it has moved a band.
  ///
  /// A band is the whole of the to-hit modifier, and for a stealthed ship an
  /// opening band is what loses the contact, so a change is worth saying.
  ///
  /// `moves` is every (observer, target, band at the start, band now), with
  /// each observer's together. When fleets close, every ship sees every enemy
  /// cross the same band at once: a hundred a side made some 4,000 lines in a
  /// round. So an observer's contacts that made the same move share one line
  /// naming them all; a contact that moved alone keeps its own.
  fn band_change_effects(moves: &[(&String, &String, Range, Range)]) -> Vec<EffectMsg> {
    moves
      .chunk_by(|a, b| a.0 == b.0)
      .flat_map(|observer_moves| {
        let mut transitions: Vec<(Range, Range)> = Vec::new();
        for (_, _, from, to) in observer_moves {
          if !transitions.contains(&(*from, *to)) {
            transitions.push((*from, *to));
          }
        }
        let observer = observer_moves[0].0;
        transitions.into_iter().map(move |(from, to)| {
          let targets: Vec<&String> = observer_moves
            .iter()
            .filter(|(_, _, f, t)| (*f, *t) == (from, to))
            .map(|(_, target, _, _)| *target)
            .collect();
          match targets.as_slice() {
            [target] => EffectMsg::about(
              observer,
              MessageCategory::Detection,
              format!("%s: %t now at {to} range (was {from})."),
            )
            .at(target),
            _ => EffectMsg::about(
              observer,
              MessageCategory::Detection,
              format!("%s: {} now at {to} range (was {from}).", join_names(targets)),
            ),
          }
        })
      })
      .collect()
  }

  /// The acquisition checks an observer could not have failed, as one line
  /// when there are several.
  ///
  /// A check that passes even on a 2 tells a referee nothing, and a loud fleet
  /// coming into range makes one per pair: thousands a round with a hundred
  /// ships a side. A check that could have failed is still reported on its
  /// own, with its arithmetic.
  fn sure_check_effects(sure: &[(&String, &String, i16, EffectMsg)]) -> Vec<EffectMsg> {
    sure
      .chunk_by(|a, b| a.0 == b.0)
      .map(|checks| {
        if let [(_, _, _, single)] = checks {
          return single.clone();
        }
        let lowest = checks.iter().map(|(_, _, dm, _)| *dm).min().unwrap_or_default();
        EffectMsg::outcome(
          checks[0].0,
          MessageCategory::Detection,
          format!(
            "%s sensor checks on {}: contact.",
            join_names(checks.iter().map(|(_, target, _, _)| *target))
          ),
          true,
        )
        .rolled(format!(
          "none could fail: lowest DM {lowest:+}, so at least {} vs 8",
          2 + lowest
        ))
      })
      .collect()
  }

  /// Rolls for every ship to find, keep or lose sight of every other.
  ///
  /// # Arguments
  /// * `ship_snapshot` - The ships as they were when the round began.
  /// * `fired` - The names of the ships that fired this round, which are easier to see.
  /// * `boost_map` - The leadership boosts in force this round.
  /// * `rng` - The random number generator to use.
  ///
  /// # Returns
  /// What was found, lost and rolled for, to report to the players.
  ///
  /// # Panics
  /// Panics if a ship leaves play during the pass, which nothing here does.
  pub fn detection_pass(
    &mut self, ship_snapshot: &BTreeMap<String, Ship>, fired: &HashSet<String>, boost_map: &BoostMap,
    rng: &mut dyn RngCore,
  ) -> Vec<EffectMsg> {
    let mut effects = Vec::new();
    // Nothing is seen through a planet or moon (see `cover`).
    let bodies = self.bodies_now();
    let names: Vec<&String> = self.ships.keys().collect();

    // Decisions are collected first and applied after, so no ship is being
    // written while another pair is still reading it.
    let mut acquired = Vec::<(String, String)>::new();
    // The bool is whether a roll was reported for this pair. A check that was
    // rolled already says how it came out, so repeating the outcome only makes
    // the results longer. Contact dropped for range is not rolled, so it has
    // nothing else to announce it.
    let mut lost = Vec::<(String, String, bool)>::new();
    // Every check that was actually rolled, reported so a referee can see why
    // a ship stayed hidden rather than having to infer it.
    let mut rolls = Vec::<EffectMsg>::new();
    // Range bands that moved, reported to whoever holds the contact.
    //
    // Only to them: you cannot judge the range to a ship you cannot see, and
    // reporting every pair would hand a player the position of ships they have
    // no contact on. Worth saying even when nothing is rolled -- the band sets
    // the to-hit modifier, and for a stealthed target an opening band is what
    // puts the contact at risk.
    let mut band_moves = Vec::<(&String, &String, Range, Range)>::new();
    // Acquisition checks that could not fail, with each one's DM, held back
    // to be reported together (see `sure_check_effects`).
    let mut sure = Vec::<(&String, &String, i16, EffectMsg)>::new();

    for observer_name in &names {
      for target_name in &names {
        if observer_name == target_name {
          continue;
        }

        let observer = self.ships.get(*observer_name).unwrap();
        let target = self.ships.get(*target_name).unwrap();

        // A ship whose sensors have no power acquires nothing. What it
        // already holds it keeps: the plot does not evaporate because the
        // engineer pulled a breaker, and High Guard has contact persisting
        // "under most circumstances".
        if !observer.sensors_powered() && !observer.contacts.iter().any(|name| name == *target_name) {
          continue;
        }

        // Team-mates always know where each other are, so there is nothing to
        // acquire and nothing that can be lost.
        if observer.team.is_some() && observer.team == target.team {
          continue;
        }

        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let band_now = find_range_band((target.get_position() - observer.get_position()).magnitude() as u32);

        let holds_contact = observer.contacts.iter().any(|name| name == *target_name);
        let behind = cover::blocking(&bodies, observer.get_position(), target.get_position());

        if holds_contact {
          if let Some(band_start) = Self::snapshot_band(ship_snapshot, observer_name, target_name) {
            if band_start != band_now {
              band_moves.push((*observer_name, *target_name, band_start, band_now));
            }
          }

          // Beyond Distant everything is an undifferentiated blip (p. 76), so
          // contact cannot be held at all.
          if band_now == Range::Distant {
            lost.push(((*observer_name).clone(), (*target_name).clone(), false));
            continue;
          }

          if let Some(body) = behind {
            effects.push(hidden_by_effect(observer_name, target_name, &body.name));
            lost.push(((*observer_name).clone(), (*target_name).clone(), true));
            continue;
          }

          // Only a stealthed ship can be lost, and only by opening the range:
          // "sensor contact ... may be lost if the range between ships extends
          // by one or more bands during an encounter" (p. 77).
          if target.stealth().is_none() {
            continue;
          }
          let Some(band_start) = Self::snapshot_band(ship_snapshot, observer_name, target_name) else {
            continue;
          };
          if band_now <= band_start {
            continue;
          }

          let terms = self.detection_dm_terms(observer_name, target_name, target, fired);
          let dm: i16 = terms.iter().map(|(_, value)| value).sum();
          let roll = roll_dice(2, rng);
          let total = i32::from(roll) + i32::from(dm);
          if total < STANDARD_ROLL_THRESHOLD {
            lost.push(((*observer_name).clone(), (*target_name).clone(), true));
          }
          rolls.push(detection_roll_effect(
            observer_name,
            target_name,
            roll,
            dm,
            total,
            if total < STANDARD_ROLL_THRESHOLD {
              "contact lost"
            } else {
              "contact held"
            },
            &terms,
          ));
        } else {
          // Acquisition needs active sensors: pinpointing a ship "requires the
          // use of active sensors" (p. 77).
          if !observer.active_sensors || band_now == Range::Distant || behind.is_some() {
            continue;
          }

          // A captain can put the sensop's attention on one particular check.
          // Detection happens either way — searching is free, not an action —
          // so this is purely the leadership boost.
          let boost = boost_for_detection(boost_map, observer_name, target_name);

          let terms = self.detection_dm_terms(observer_name, target_name, target, fired);
          let dm: i16 = terms.iter().map(|(_, value)| value).sum::<i16>() + boost;
          let roll = roll_dice(2, rng);
          let total = i32::from(roll) + i32::from(dm);
          let found = total >= STANDARD_ROLL_THRESHOLD;
          if found {
            acquired.push(((*observer_name).clone(), (*target_name).clone()));
          }
          let outcome = if found { "contact" } else { "no contact" };
          let check = detection_roll_effect(observer_name, target_name, roll, dm, total, outcome, &terms);
          if 2 + i32::from(dm) >= STANDARD_ROLL_THRESHOLD {
            sure.push((*observer_name, *target_name, dm, check));
          } else {
            rolls.push(check);
          }
        }
      }
    }

    effects.append(&mut Self::band_change_effects(&band_moves));
    effects.append(&mut Self::sure_check_effects(&sure));
    effects.append(&mut rolls);
    effects.append(&mut self.apply_detection_changes(&lost, &acquired));
    effects
  }

  /// Add and remove the contacts a detection pass decided on.
  ///
  /// Applied after every pair has been resolved rather than as they are
  /// decided, so no ship is written while another pair is still reading it.
  fn apply_detection_changes(
    &mut self, lost: &[(String, String, bool)], acquired: &[(String, String)],
  ) -> Vec<EffectMsg> {
    let mut effects = Vec::new();

    for (observer_name, target_name, rolled) in lost {
      let observer = self.ships.get_mut(observer_name).unwrap();
      observer.contacts.retain(|name| name != target_name);
      // A lock cannot outlive the contact it was built on.
      observer.sensor_locks.retain(|name| name != target_name);
      // Only announce a loss nothing else has reported. A failed reacquisition
      // already printed its roll, ending in "contact lost".
      if !rolled {
        effects.push(
          EffectMsg::about(
            observer_name,
            MessageCategory::Detection,
            "%s has lost sensor contact with %t: out of range.".to_string(),
          )
          .at(target_name),
        );
      }
    }

    // Acquisitions are never announced separately: every one of them came from
    // a check, and that check's line already ends in "contact".
    for (observer_name, target_name) in acquired {
      let observer = self.ships.get_mut(observer_name).unwrap();
      observer.contacts.push(target_name.clone());
      observer.contacts.sort();
    }

    effects
  }

  /// The DM on `observer`'s sensor check against `target`.
  ///
  /// The same sum whether this is a first acquisition or a reacquisition after
  /// the range opened: how hard a ship is to see does not depend on whether the
  /// looker has seen it before. See `rules_tables::emissions_mod` for why High
  /// Guard's two tables are treated as one.
  #[cfg(test)]
  fn detection_dm(&self, observer_name: &str, target_name: &str, target: &Ship, fired: &HashSet<String>) -> i16 {
    self
      .detection_dm_terms(observer_name, target_name, target, fired)
      .iter()
      .map(|(_, value)| value)
      .sum()
  }

  /// The detection DM broken into named terms, in the order they are reasoned
  /// about: what the observer brings, then what the target gives away.
  ///
  /// A detection DM is eight or so numbers summed into one, and as one number
  /// it cannot be checked. A net DM+9 against an Advanced-stealth hull three
  /// TLs above the observer looks wrong until the itemised form shows the
  /// target was under 5G thrust, running active sensors, shooting, and hot
  /// from its criticals -- at which point it is obviously right.
  fn detection_dm_terms(
    &self, observer_name: &str, target_name: &str, target: &Ship, fired: &HashSet<String>,
  ) -> Vec<(&'static str, i16)> {
    let observer = self.ships.get(observer_name).unwrap();
    detection_terms(observer, target, emissions_of(target, fired.contains(target_name)))
  }

  /// A message saying `ship_name` cannot `what` because `station` is out, or
  /// `None` when the station is working (or the ship is gone).
  fn station_down_effect(&self, ship_name: &str, station: BridgeStation, what: &str) -> Option<EffectMsg> {
    let working = self.ships.get(ship_name)?.station_working(station);
    (!working).then(|| {
      EffectMsg::about(
        ship_name,
        MessageCategory::Critical,
        format!("{ship_name} cannot {what}: its {station} station is out."),
      )
    })
  }

  /// The captains' revives, as the round ends: `orders` is each ship and
  /// how many of its frozen watch to wake. They "replace disabled or killed
  /// crew members the following turn" (High Guard p. 27), which is the next
  /// round from here, and lift whatever crew DM the losses carried.
  #[must_use]
  pub fn revive_watch_pass(&mut self, orders: &[(String, u32)]) -> Vec<EffectMsg> {
    orders
      .iter()
      .filter_map(|(ship_name, count)| {
        let ship = self.ships.get_mut(ship_name)?;
        let in_berths = ship.frozen_watch;
        let short = ship.design.crew.saturating_sub(ship.current_crew);
        let revived = ship.revive_watch(*count);
        let line = if revived == 0 {
          if in_berths == 0 {
            "%s has no frozen watch to revive.".to_string()
          } else if short == 0 {
            format!("%s's crew is at full strength; the frozen watch of {in_berths} stays in the berths.")
          } else {
            "%s revives nobody.".to_string()
          }
        } else {
          let dm = ship.crew_dm_terms()[0].1;
          let checks = if dm < 0 {
            format!("; still DM{dm} to every check")
          } else {
            String::new()
          };
          format!(
            "%s revives {revived} of the frozen watch: crew back to {}%, {} left in the berths{checks}.",
            ship.crew_percent(),
            ship.frozen_watch
          )
        };
        Some(EffectMsg::outcome(ship_name, MessageCategory::Info, line, revived > 0))
      })
      .collect()
  }

  /// Count disabled bridge stations down at the end of the round.
  pub fn tick_bridge_stations(&mut self) {
    for ship in self.ships.values_mut() {
      ship.tick_bridge_stations();
    }
  }

  /// Clear the per-round comms jamming flags.
  ///
  /// Called at the end of the round, after hand-offs have been resolved, so a
  /// jam lasts exactly the round it was made in.
  pub fn clear_comms_jamming(&mut self) {
    for ship in self.ships.values_mut() {
      ship.comms_jammed = false;
    }
  }

  /// The ships sharing their picture this round, with what each of them holds,
  /// and anything that has to be said about those that cannot share.
  ///
  /// Snapshotted before anything is shared, so a hand-off cannot be relayed
  /// onward within the same pass.
  fn handoff_hosts(&self) -> (Vec<HandoffHost>, Vec<EffectMsg>) {
    let mut effects = Vec::new();
    let mut hosts: Vec<HandoffHost> = Vec::new();
    for (name, ship) in &self.ships {
      // A jammed ship cannot send: jamming stops communication, and a
      // hand-off is communication. Jamming already announces itself, so it
      // needs no message here.
      if !ship.handoff_sensors || ship.team.is_none() || ship.comms_jammed {
        continue;
      }
      // Sending takes the comms station, and the computer to package the
      // picture. Said only when there was a picture to send.
      if let Some(station) = ship.handoff_station_down() {
        if !ship.contacts.is_empty() {
          effects.push(EffectMsg::about(
            name,
            MessageCategory::Handoff,
            format!("%s cannot hand off its sensor picture: its {station} station is out."),
          ));
        }
        continue;
      }
      // Spare Bandwidth, not the rating: a ship whose computer is full of
      // Evade and Fire Control has nothing left to run the link with, which
      // is a real decision rather than an accident (High Guard p. 78).
      if ship.bandwidth_spare() == 0 && ship.running_level(SoftwareKind::BattleNetwork).is_none() {
        // Say so rather than failing quietly. A ship with no Bandwidth left --
        // a bad enough bridge crit will take it, and so will running too much
        // software -- looks exactly like one that is sharing fine. Only worth
        // saying when there is a picture to share.
        if !ship.contacts.is_empty() {
          effects.push(EffectMsg::about(
            name,
            MessageCategory::Handoff,
            "%s cannot hand off its sensor picture: no computer Bandwidth available.".to_string(),
          ));
        }
        continue;
      }
      hosts.push((name.clone(), ship.get_position(), ship.contacts.clone()));
    }
    (hosts, effects)
  }

  /// Share contacts along the team's hand-off links.
  ///
  /// High Guard p. 77: ships in a squadron can pass their sensor picture to
  /// each other over comms, so a sensop that succeeds covers those that failed.
  /// It needs no check and no action — only a point of computer Bandwidth at
  /// each end — so this runs automatically after the detection pass for any
  /// ship whose crew has switched hand-off on.
  ///
  /// Three limits from the text:
  ///
  /// * the link costs one Bandwidth from **both** host and recipient, so a
  ///   ship with none available can neither send nor receive;
  /// * it breaks beyond Distant, which is why the range is checked per pair;
  /// * "ships that receive hand-off sensory data cannot then hand-off that data
  ///   to additional ships", so this is a single hop — sharing reads from the
  ///   picture each host acquired itself, not from what it was given.
  ///
  /// A hand-off can convey a contact the recipient could never have acquired
  /// alone, which is the whole point: a squadron can post one picket with
  /// excellent sensors running fully active while everyone else stays quiet and
  /// still shoots at what the picket sees.
  ///
  /// # Panics
  /// Panics if a ship leaves play during the pass, which nothing here does.
  #[allow(clippy::too_many_lines)]
  pub fn sensor_handoff_pass(&mut self) -> Vec<EffectMsg> {
    let (hosts, mut effects) = self.handoff_hosts();
    if hosts.is_empty() {
      return effects;
    }

    // What each host can still carry. "The ship can hand-off its sensor data
    // to a maximum of five other ships" on five spare Bandwidth (High Guard
    // p. 78), so the host's spare is a count of links, not a gate. Battle
    // Network buys out of that count entirely: the program feeds every allied
    // ship in range for its own Bandwidth and no more, which is what makes it
    // worth 10 points to a carrier with forty fighters out.
    let mut host_links: HashMap<String, u32> = hosts
      .iter()
      .map(|(name, _, _)| {
        let ship = self.ships.get(name).unwrap();
        (name.clone(), ship.bandwidth_spare())
      })
      .collect();
    let host_networks: HashMap<String, Option<u8>> = hosts
      .iter()
      .map(|(name, _, _)| {
        let ship = self.ships.get(name).unwrap();
        (name.clone(), ship.running_level(SoftwareKind::BattleNetwork))
      })
      .collect();

    let mut shared = Vec::<(String, String, String)>::new();
    for (recipient_name, recipient) in &self.ships {
      let Some(team) = recipient.team else { continue };
      if recipient.comms_jammed || recipient.handoff_station_down().is_some() {
        continue;
      }
      // Same reasoning as the host side: a recipient with no Bandwidth is told
      // so, but only once something was actually held out to it. A recipient
      // pays its point whether or not the host is running Battle Network.
      let no_bandwidth = recipient.bandwidth_spare() == 0;
      let mut missed_a_handoff = false;
      // Hand-offs refused for range, so the crew is told why rather than
      // watching a team-mate hold a contact they never receive. Gathered per
      // recipient and said once, since a silent refusal repeats every round.
      let mut distant_hosts = std::collections::BTreeSet::<String>::new();
      let mut distant_contacts = std::collections::BTreeSet::<String>::new();
      let here = recipient.get_position();

      for (host_name, host_pos, host_contacts) in &hosts {
        if host_name == recipient_name {
          continue;
        }
        // Same side, and close enough for the link to hold.
        if self.ships.get(host_name).unwrap().team != Some(team) {
          continue;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let distance = (*host_pos - here).magnitude() as u32;
        let band = find_range_band(distance);

        // Battle Network/1 reaches every allied ship within Medium, /2 within
        // Long (High Guard p. 73). Inside that, the link costs the host
        // nothing further; outside it, or without the program, it spends one
        // of the host's spare points.
        let networked = match host_networks.get(host_name).copied().flatten() {
          Some(1) => band <= Range::Medium,
          Some(_) => band <= Range::Long,
          None => false,
        };
        if !networked && host_links.get(host_name).copied().unwrap_or(0) == 0 {
          continue;
        }
        // One point buys the link to this ship, however many contacts travel
        // along it -- the book counts ships fed, not contacts shared.
        let mut link_paid = networked;

        if band == Range::Distant {
          if host_contacts
            .iter()
            .any(|contact| contact != recipient_name && !recipient.contacts.contains(contact))
          {
            distant_hosts.insert(host_name.clone());
          }
          continue;
        }

        for contact in host_contacts {
          if contact == recipient_name || recipient.contacts.contains(contact) {
            continue;
          }
          // A hand-off cannot give the recipient a contact it could not hold.
          // Beyond Distant everything is an undifferentiated blip (p. 76), and
          // the detection pass drops any contact held that far out -- so a
          // hand-off that ignored the recipient's own range to the contact
          // re-created it every round, one pass dropping what the other had
          // just shared, and the contact never went away. The link's own
          // range is checked above; this is the contact's.
          let Some(contact_ship) = self.ships.get(contact) else {
            continue;
          };
          #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
          let to_contact = (contact_ship.get_position() - here).magnitude() as u32;
          if find_range_band(to_contact) == Range::Distant {
            distant_contacts.insert(contact.clone());
            continue;
          }
          if no_bandwidth {
            missed_a_handoff = true;
          } else {
            if !link_paid {
              if let Some(left) = host_links.get_mut(host_name) {
                *left = left.saturating_sub(1);
              }
              link_paid = true;
            }
            shared.push((recipient_name.clone(), contact.clone(), host_name.clone()));
          }
        }
      }

      if missed_a_handoff {
        effects.push(EffectMsg::about(
          recipient_name,
          MessageCategory::Handoff,
          "%s cannot receive a sensor hand-off: no computer Bandwidth available.".to_string(),
        ));
      }
      if !distant_hosts.is_empty() {
        effects.push(EffectMsg::about(
          recipient_name,
          MessageCategory::Handoff,
          format!(
            "%s is beyond Distant from {} and cannot take a hand-off from {}.",
            join_names(&distant_hosts),
            if distant_hosts.len() == 1 { "it" } else { "them" }
          ),
        ));
      }
      if !distant_contacts.is_empty() {
        effects.push(EffectMsg::about(
          recipient_name,
          MessageCategory::Handoff,
          format!(
            "%s cannot be handed a contact on {}: beyond Distant, where nothing can be held.",
            join_names(&distant_contacts)
          ),
        ));
      }
    }

    for (recipient_name, contact, host_name) in shared {
      let recipient = self.ships.get_mut(&recipient_name).unwrap();
      if recipient.contacts.contains(&contact) {
        continue;
      }
      recipient.contacts.push(contact.clone());
      recipient.contacts.sort();
      effects.push(
        EffectMsg::about(
          &recipient_name,
          MessageCategory::Handoff,
          "%s receives contact on %c from %t.".to_string(),
        )
        .at(&host_name)
        .on(&contact),
      );
    }

    effects
  }

  /// The range band between two ships as it was at the start of the round.
  ///
  /// `None` when either ship was not in the snapshot, which means it joined
  /// mid-round and so cannot have opened the range during it.
  fn snapshot_band(snapshot: &BTreeMap<String, Ship>, observer: &str, target: &str) -> Option<Range> {
    let observer = snapshot.get(observer)?;
    let target = snapshot.get(target)?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let distance = (target.get_position() - observer.get_position()).magnitude() as u32;
    Some(find_range_band(distance))
  }

  /// Drop missiles whose target no longer exists, reporting each as exhausted.
  ///
  /// A missile names its target, which every deep copy checks is in play
  /// (see [`Self::check_references`]). Because the live state is deep-copied
  /// to answer any request for entities, one orphaned missile makes the whole scenario
  /// unreadable: the client stops receiving updates and sits on stale state,
  /// still offering the dead ship as a target.
  ///
  /// The referee's Remove already dropped them. Ships destroyed in combat and
  /// ships that jumped out did not, which is the more common way for a target
  /// to disappear while something is still flying at it.
  ///
  /// Reported as exhausted rather than deleted silently, so the salvo visibly
  /// goes away instead of vanishing between frames.
  pub fn prune_orphaned_missiles(&mut self) -> Vec<EffectMsg> {
    let orphaned: Vec<(String, Vec3)> = self
      .missiles
      .iter()
      .filter(|(_, missile)| !self.ships.contains_key(&missile.target))
      .map(|(name, missile)| (name.clone(), missile.get_position()))
      .collect();

    orphaned
      .into_iter()
      .map(|(name, position)| {
        debug!("(Entity.prune_orphaned_missiles) Missile {name} lost its target.");
        self.missiles.remove(&name);
        EffectMsg::ExhaustedMissile { position }
      })
      .collect()
  }

  /// Drop contacts and sensor locks naming ships that no longer exist.
  ///
  /// Called after ships leave play - destroyed, jumped out or removed by the
  /// referee - so nothing keeps tracking a name that is gone.
  pub fn prune_ship_references(&mut self) {
    let present: HashSet<String> = self.ships.keys().cloned().collect();
    for ship in self.ships.values_mut() {
      ship.contacts.retain(|other| present.contains(other));
      ship.sensor_locks.retain(|other| present.contains(other));
    }
  }

  /// Rewrite everything that names `from` to name `to`: contacts, sensor locks
  /// and missile targets.
  ///
  /// Renaming used to leave `sensor_locks` pointing at the old name, silently
  /// dropping the lock, and missiles pointing at a target that no longer
  /// existed — which is worse than silent, because an unresolvable missile
  /// target makes the whole scenario fail to serialize.
  fn rename_ship_references(&mut self, from: &str, to: &str) {
    // A missile holds its target by name and resolves it on every deep copy,
    // so a rename that does not follow leaves the missile pointing at a ship
    // that no longer exists under that name. It holds its launcher by name
    // too, for her sensor lock and the credit when it hits.
    for missile in self.missiles.values_mut() {
      if missile.target == from {
        missile.target = to.to_string();
      }
      if missile.source == from {
        missile.source = to.to_string();
      }
    }
    if let Some(launcher) = self.launchers.remove(from) {
      self.launchers.insert(to.to_string(), launcher);
    }

    for ship in self.ships.values_mut() {
      for name in ship.contacts.iter_mut().chain(ship.sensor_locks.iter_mut()) {
        if name == from {
          to.clone_into(name);
        }
      }
    }
  }

  /// Whether `name` may be ordered to land on `body`: it must be a planet,
  /// and she must be streamlined with a drive that beats its surface pull.
  ///
  /// # Errors
  /// Why she cannot land there.
  pub fn check_can_land(&self, name: &str, body: &str) -> Result<(), String> {
    let ship = self.ships.get(name).ok_or_else(|| format!("No ship called '{name}'."))?;
    let bodies = self.bodies_now();
    let body = bodies
      .iter()
      .find(|candidate| candidate.name == body)
      .ok_or_else(|| format!("{body} is not a planet: a ship can only land on a planet."))?;
    let thrust = G * f64::from(ship.max_acceleration());
    gravity::cannot_land(body, ship.design.streamlined, thrust)
      .map_or(Ok(()), |reason| Err(format!("{name} cannot land: {reason}")))
  }

  /// Whether the safeties let `name` take `plan`: with them on, her computer
  /// will not take a plan that flies her into a planet within
  /// [`ASSIGN_LOOKAHEAD`] turns -- unless the plan she has would too, when the
  /// new one is no worse and the pilot must be free to try.
  ///
  /// # Errors
  /// Why the plan is refused.
  pub fn check_plan_is_safe(&self, name: &str, plan: &FlightPlan) -> Result<(), String> {
    let Some(ship) = self.ships.get(name) else {
      return Ok(());
    };
    if ship.safeties_off {
      return Ok(());
    }
    let bodies = self.bodies_now();
    let mut trial = ship.clone();
    trial.set_flight_plan(plan)?;
    match trial.crash_ahead(&bodies, ASSIGN_LOOKAHEAD) {
      Some(body) if ship.crash_ahead(&bodies, ASSIGN_LOOKAHEAD).is_none() => {
        Err(format!("Safeties on: {name}'s computer will not fly a course into {body}."))
      }
      _ => Ok(()),
    }
  }

  /// Each ship whose plan runs her into a body within [`ASSIGN_LOOKAHEAD`]
  /// turns, by her name: when, and whether anything can save her. Worked out
  /// as the world is sent, for her crew to see, and never stored.
  fn collision_warnings(&self, bodies: &[Body]) -> std::collections::BTreeMap<String, CollisionWarning> {
    let mut work = gravity::Work::for_every_ship_avoiding();
    self
      .ships
      .values()
      .filter_map(|ship| {
        let (turns, name) = ship.crash_turn(bodies, ASSIGN_LOOKAHEAD)?;
        let body = bodies.iter().find(|body| body.name == name)?;
        let thrust = G * f64::from(ship.max_acceleration());
        let doomed = !ship.can_accelerate()
          || thrust <= 0.0
          || matches!(
            avoid_within(bodies, body, ship.get_position(), ship.get_velocity(), thrust, &mut work),
            Avoidance::Doomed(_)
          );
        Some((
          ship.get_name().to_string(),
          CollisionWarning {
            body: name,
            turns,
            doomed,
          },
        ))
      })
      .collect()
  }

  /// Direct fire needs a clear line: a shot cannot pass through a planet or
  /// moon (see [`cover`]), so it is dropped and the attacker told what is in
  /// the way. Missiles and torpedoes are launched regardless, and meet the
  /// world on their flight if it is in their path. Judged on the snapshot.
  fn drop_fire_through_planets(
    &self, fire_actions: Vec<(String, Vec<ShipAction>)>, ship_snapshot: &BTreeMap<String, Ship>,
  ) -> (Vec<(String, Vec<ShipAction>)>, Vec<EffectMsg>) {
    if self.planets.is_empty() {
      return (fire_actions, Vec::new());
    }
    let bodies = self.bodies_now();
    let mut told = std::collections::BTreeMap::<(String, String), String>::new();
    let kept = fire_actions
      .into_iter()
      .map(|(name, actions)| {
        let actions = actions
          .into_iter()
          .filter(|action| {
            let ShipAction::FireAction {
              weapon_id,
              target,
              firing_kind,
              ..
            } = action
            else {
              return true;
            };
            let (Some(attacker), Some(defender)) = (ship_snapshot.get(&name), ship_snapshot.get(target)) else {
              return true;
            };
            let kind = firing_kind.or_else(|| {
              attacker
                .weapons()
                .get(*weapon_id)
                .and_then(|weapon| weapon.kinds().first().copied())
            });
            if matches!(kind, Some(crate::ship::WeaponType::Missile | crate::ship::WeaponType::Torpedo)) {
              return true;
            }
            match cover::blocking(&bodies, attacker.get_position(), defender.get_position()) {
              Some(body) => {
                told.insert((name.clone(), target.clone()), body.name.clone());
                false
              }
              None => true,
            }
          })
          .collect();
        (name, actions)
      })
      .collect();
    let effects = told
      .into_iter()
      .map(|((attacker, target), body)| {
        EffectMsg::about(
          &attacker,
          MessageCategory::Attack,
          format!("%s cannot fire on %t: {body} is in the way."),
        )
        .at(&target)
      })
      .collect();
    (kept, effects)
  }

  /// Each ship whose plan has come to setting her down: one stopped just
  /// above the body is set down on it. One that is not (her course drifted,
  /// or the body is gone) is not: the setting down is struck from her plan,
  /// and her pilot is told.
  fn set_down(&mut self, bodies: &[Body]) -> Vec<EffectMsg> {
    let mut effects = Vec::new();
    for ship in self.ships.values_mut() {
      let Some(name) = ship.plan.setting_down().map(str::to_string) else {
        continue;
      };
      let landed = bodies
        .iter()
        .find(|body| body.name == name)
        .and_then(|body| Some((body, gravity::touchdown(body, ship.get_position(), ship.get_velocity())?)));
      let line = if let Some((body, landed)) = landed {
        ship.set_position(body.position + landed.at);
        ship.set_velocity(body.velocity);
        ship.landed = Some(landed);
        ship.plan = FlightPlan::default();
        format!("%s has landed on {name}.")
      } else {
        ship.plan.skip_first();
        format!("%s could not set down on {name}: she is not stopped just above the ground.")
      };
      effects.push(EffectMsg::about(ship.get_name(), MessageCategory::Info, line));
    }
    effects
  }

  /// The bodies as each coming turn starts, the next turn first: the planets
  /// moved on copies exactly as the turns will move them, so a plan worked
  /// out among these is flown to the same place when the turns are played.
  pub(crate) fn bodies_ahead(&self) -> impl Iterator<Item = Vec<Body>> {
    let names: Vec<String> = self.planets.keys().cloned().collect();
    let mut planets = self.planets.clone();
    std::iter::repeat_with(move || {
      move_planets(&mut planets);
      names
        .iter()
        .map(|name| Body::at_turn_start(&planets[name], &|name| planets.get(name), DELTA_TIME_F64))
        .collect()
    })
  }

  /// Before the ships fly: any whose plan would carry her into a body within
  /// [`GUARD_LOOKAHEAD`] turns has her flight computer take the helm and
  /// steer clear (see [`avoid_within`]), unless her pilot has turned the safeties
  /// off. A ship that cannot burn is only warned of.
  fn guard_ships(&mut self, bodies: &[Body]) -> Vec<EffectMsg> {
    let mut effects = Vec::new();
    let mut work = gravity::Work::for_every_ship_avoiding();
    for ship in self.ships.values_mut() {
      if ship.safeties_off {
        continue;
      }
      let Some(body) = ship
        .crash_ahead(bodies, GUARD_LOOKAHEAD)
        .and_then(|name| bodies.iter().find(|body| body.name == name))
      else {
        continue;
      };
      let name = ship.get_name().to_string();
      if !ship.can_accelerate() || ship.max_acceleration() == 0 {
        effects.push(EffectMsg::about(
          &name,
          MessageCategory::Info,
          format!("%s is falling toward {} and cannot burn to avoid it.", body.name),
        ));
        continue;
      }
      let thrust = G * f64::from(ship.max_acceleration());
      let avoidance = avoid_within(bodies, body, ship.get_position(), ship.get_velocity(), thrust, &mut work);
      if let Err(error) = ship.set_flight_plan(avoidance.plan()) {
        warn!("(Entities.guard_ships) {name} could not take the avoiding plan: {error}");
        continue;
      }
      let line = match avoidance {
        Avoidance::Stop(_) => format!("%s's computer took the helm to avoid {}, stopping her above it.", body.name),
        Avoidance::Flee(_) => format!("%s's computer took the helm to avoid {}, burning hard away from it.", body.name),
        Avoidance::Doomed(_) => format!(
          "%s cannot avoid {}: her computer is burning hard away, but she is going in.",
          body.name
        ),
      };
      effects.push(EffectMsg::about(&name, MessageCategory::Info, line));
    }
    effects
  }

  /// The planets as bodies that pull, where they are now.
  #[must_use]
  pub fn bodies_now(&self) -> Vec<Body> {
    self
      .planets
      .values()
      .map(|planet| Body::at_turn_start(planet, &|name| self.planets.get(name), 0.0))
      .collect()
  }

  /// What gravity is doing to each ship near a body, by her name: worked out
  /// as the world is sent, for her crew to see, and never stored.
  fn gravity_reports(&self, bodies: &[Body]) -> std::collections::BTreeMap<String, GravityReport> {
    self
      .ships
      .values()
      .filter_map(|ship| {
        let thrust = ship.can_accelerate().then(|| f64::from(ship.max_acceleration()) * G);
        let mut report = GravityReport::at(bodies, ship.get_position(), thrust)?;
        // A ship whose plan leaves the pull to act is falling, and so is
        // one who cannot burn: neither is making any counter-burn.
        if ship.plan.grav_comp_off() || thrust.is_none() {
          report.burn = 0.0;
          report.falling = bodies
            .iter()
            .find(|body| body.name == report.body)
            .map(|body| gravity::FallPath::round(body, ship.get_position(), ship.get_velocity()));
        }
        Some((ship.get_name().to_string(), report))
      })
      .collect()
  }

  /// Where each ship will be at the end of next turn, by her name: the turn
  /// flown on copies of her, with the bodies and without, so what a client
  /// draws is what the turn will do. Never stored.
  fn next_turns(&self, bodies: &[Body]) -> std::collections::BTreeMap<String, NextTurn> {
    self
      .ships
      .values()
      .filter_map(|ship| {
        if ship.current_hull == 0 {
          return None;
        }
        let at = ship.get_position();
        let mut planned = ship.clone();
        planned.fly_quietly(&[]);
        let mut flown = ship.clone();
        let impact = match flown.fly_quietly(bodies) {
          Some(UpdateAction::ShipCrashed { body }) => Some(body),
          _ => None,
        };
        Some((
          ship.get_name().to_string(),
          NextTurn {
            coast: ship.get_velocity() * DELTA_TIME_F64,
            planned: planned.get_position() - at,
            flown: flown.get_position() - at,
            impact,
          },
        ))
      })
      .collect()
  }

  /// Its easier to assume actions will stay the same round to round.
  /// Given that scrub the actions so that actions are removed if:
  /// 1) They are a fire action and the target is no longer present.
  /// 2) They are a sensor action and the target is no longer present.
  /// 3) They are a jam missiles action and there are no missiles incoming.
  /// 4) They are a sensor lock action and a sensor lock has been achieved.
  /// 5) They are a break sensor lock action and the sensor lock has been broken.
  pub fn reset_actions(&mut self) {
    self.actions.iter_mut().for_each(|(ship_name, actions)| {
      // Find the actual ship. If it no longer exists we don't need any of these actions.
      if !self.ships.contains_key(ship_name) {
        actions.clear();
        return;
      }

      // Whether THIS ship already holds a sensor lock on `target`. SensorLock
      // is an *attempt*; once successful the lock persists in the attacker's
      // `sensor_locks` and the queued action should drop. Re-queue manually
      // if the lock is later broken.
      let attacker_has_lock_on = |target: &str| -> bool {
        self
          .ships
          .get(ship_name)
          .is_some_and(|s| s.sensor_locks.iter().any(|n| n == target))
      };

      actions.retain_mut(|action| {
        match action {
          // Keep FireActions, JamComms if the target still exists.
          ShipAction::JamComms { target, .. } | ShipAction::FireAction { target, .. } => {
            self.ships.contains_key(target)
          }
          // Keep SensorLock only while the lock isn't yet established.
          ShipAction::SensorLock { target, .. } => self.ships.contains_key(target) && !attacker_has_lock_on(target),
          // Keep BreakSensorLock if the target still exists and the target has a sensor lock.
          ShipAction::BreakSensorLock { target, .. } => {
            if let Some(target_ship) = self.ships.get(target) {
              return target_ship.sensor_locks.contains(ship_name);
            }
            false
          }
          // Keep JamMissiles and PointDefense in all cases.
          ShipAction::PointDefenseAction { .. } | ShipAction::JamMissiles { .. } => true,
          // A Land order stands until the craft is aboard, or the carrier is
          // gone.
          ShipAction::Land { carrier } => self.ships.contains_key(carrier),
          // A Launch stands until every craft on it is out: those the tubes
          // had no room for wait for next round. Craft launched, lost, or in
          // a berth release (which runs on its own) come off the list.
          ShipAction::Launch { craft } => {
            let carrier = &self.ships[ship_name.as_str()];
            craft.retain(|name| carrier.craft_aboard(name).is_some() && !carrier.in_flight_op(name));
            !craft.is_empty()
          }
          // Engineer actions should be scrubbed each turn - they are one-time actions.
          // LeadershipCheck is also one-shot (the captain re-queues it each
          // turn through the Captain HUD).
          // Anti-actions are consumed by `merge` and should never reach here, but
          // strip them defensively if they do.
          // A Reload is a round's work, chosen again each time it is wanted:
          // nothing reloads by itself.
          ShipAction::DeleteFireAction { .. }
          | ShipAction::ReloadAction { .. }
          | ShipAction::DeleteReloadAction { .. }
          | ShipAction::Jump { .. }
          | ShipAction::OverloadDrive { .. }
          | ShipAction::OverloadPlant { .. }
          | ShipAction::Repair { .. }
          | ShipAction::ComputerRepair { .. }
          | ShipAction::DeleteComputerRepair { .. }
          | ShipAction::SetPower { .. }
          | ShipAction::LeadershipCheck { .. }
          | ShipAction::ReviveWatch { .. }
          | ShipAction::ClearLand
          | ShipAction::ClearSensorAction { .. }
          | ShipAction::ClearEngineerAction { .. }
          | ShipAction::ClearLeadershipCheck
          | ShipAction::ClearActions => false,
        }
      });
    });
    self.actions.retain(|(_ship_name, actions)| {
      // If there are no actions for a ship, remove the ship from the actions list.
      !actions.is_empty()
    });
  }

  /// Evaluate all queued engineer actions at end-of-turn.
  ///
  /// Engineer actions are deferred from when the player queues them through
  /// `ModifyActions` to the end of the turn. This method walks the queued
  /// list, dispatches each action's specific helper
  /// (`process_overload_drive`, `process_overload_plant`, or `process_repair`),
  /// flags `engineer_action_taken` on the ship, and wraps each result in an
  /// `EffectMsg::EngineerAction` so it rides the existing `Effects` channel
  /// out to the FE.
  ///
  /// Defensive behavior:
  /// * If a ship is missing from `self.ships`, that entry is logged and skipped.
  /// * If `engineer_action_taken` is already true (shouldn't happen because
  ///   the per-turn reset clears it before this runs), the action is logged
  ///   and skipped to avoid double evaluation.
  /// * Non-engineer actions in the per-ship list are silently ignored — the
  ///   caller is expected to filter, but we don't trust it.
  ///
  /// # Arguments
  /// * `actions` - The engineer actions queued for this turn, grouped by ship.
  /// * `rng` - The random number generator used for skill checks.
  ///
  /// # Returns
  /// One `EffectMsg::EngineerAction` per evaluated action, in input order.
  ///
  /// # Panics
  /// Panics if a ship leaves play while her own engineers are acting, which nothing here does.
  pub fn engineer_actions(
    &mut self, actions: &[(String, Vec<ShipAction>)], boost_map: &BoostMap, rng: &mut dyn RngCore,
  ) -> Vec<EffectMsg> {
    let mut effects = Vec::new();
    // Ships that successfully jumped this turn — removed from the world after
    // the loop, since iteration borrows `self.ships`.
    let mut jumped_ships = Vec::<String>::new();

    for (ship_name, ship_actions) in actions {
      if !self.ships.contains_key(ship_name) {
        warn!("(engineer_actions) Cannot find ship {ship_name} for engineer action.");
        continue;
      }

      // One job per engineer: two of them can repair two systems in a round,
      // but neither can be in two places at once.
      let mut worked = HashSet::<usize>::new();

      // The Auto-Repair pool for this round. Each point is either an attempt
      // the computer makes itself or a DM on someone else's (CRB p. 161).
      // The attempts are ordered explicitly; whatever is left over goes to
      // the engineers' own repairs, since an unspent point does nothing.
      let mut auto_repair_left = self.ships.get(ship_name).unwrap().auto_repair_mod();
      for action in ship_actions {
        if let ShipAction::ComputerRepair { system } = action {
          if auto_repair_left == 0 {
            effects.push(EffectMsg::about(
              ship_name,
              MessageCategory::Engineering,
              format!(
                "%s's computer has no Auto-Repair capacity left for the {}.",
                String::from(*system)
              ),
            ));
            continue;
          }
          auto_repair_left -= 1;
          effects.push(self.process_computer_repair(ship_name, *system, rng).into_message());
        }
      }

      for action in ship_actions {
        let Some(engineer) = engineer_of(action) else {
          // Caller is expected to filter, but be defensive. A computer repair
          // belongs to nobody and was handled above.
          continue;
        };
        if !worked.insert(engineer) {
          warn!("(engineer_actions) {ship_name}'s engineer #{engineer} already has a job; skipping {action:?}.");
          continue;
        }
        self.ships.get_mut(ship_name).unwrap().set_engineer_action_taken(true);

        let boost = boost_for_engineer(boost_map, ship_name, engineer);

        // Crits a failed overload does to its own ship, reported after the
        // check that caused them.
        let mut crits = Vec::new();
        let result = match action {
          ShipAction::OverloadDrive { .. } => self.process_overload_drive(ship_name, engineer, boost, &mut crits, rng),
          ShipAction::OverloadPlant { .. } => self.process_overload_plant(ship_name, engineer, boost, &mut crits, rng),
          ShipAction::Repair { system, .. } => {
            let lent = auto_repair_left;
            auto_repair_left = 0;
            self.process_repair(ship_name, *system, engineer, boost, lent, rng)
          }
          ShipAction::SetPower { system, online, .. } => {
            self.process_set_power(ship_name, *system, *online, engineer, boost, rng)
          }
          ShipAction::Jump { .. } => {
            let (result, jumped) = self.process_jump(ship_name, engineer, boost, rng);
            if jumped {
              jumped_ships.push(ship_name.clone());
              let team = self.ships.get(ship_name).and_then(|ship| ship.team);
              self.departed.push(Departure {
                name: ship_name.clone(),
                team,
                safe: result.success,
              });
              // The craft aboard go with her, as her ships of the side.
              let craft: Vec<(String, Option<Team>)> = self.ships.get(ship_name).map_or_else(Vec::new, |ship| {
                ship
                  .embarked
                  .iter()
                  .map(|craft| (craft.get_name().to_string(), craft.team))
                  .collect()
              });
              for (name, team) in craft {
                self.departed.push(Departure {
                  name,
                  team,
                  safe: result.success,
                });
              }
            }
            result
          }
          // Caller is expected to filter, but be defensive.
          _ => continue,
        };
        effects.push(result.into_message());
        effects.append(&mut crits);
      }
    }

    let jumped_any = !jumped_ships.is_empty();
    for ship_name in jumped_ships {
      self.jumped.extend(self.ships.remove(&ship_name));
    }
    if jumped_any {
      self.prune_ship_references();
      effects.append(&mut self.prune_orphaned_missiles());
    }

    effects
  }

  /// The jump check's DM for speed relative to the nearest star: -1 at
  /// [`JUMP_SPEED_FIRST_DM`] and -1 more for each tenfold after. None in a
  /// scenario with no star.
  fn jump_speed_dm(&self, position: Vec3, velocity: Vec3) -> i16 {
    self.jump_speed(position, velocity).map_or(0, |speed| speed.dm)
  }

  /// A ship's speed relative to the nearest star and the jump DM it gives,
  /// or `None` in a scenario with no star.
  fn jump_speed(&self, position: Vec3, velocity: Vec3) -> Option<JumpSpeed> {
    self
      .planets
      .values()
      .filter(|planet| planet.mass >= STAR_MASS_KG)
      .min_by(|a, b| {
        (a.get_position() - position)
          .magnitude()
          .total_cmp(&(b.get_position() - position).magnitude())
      })
      .map(|star| {
        let speed = (velocity - star.get_velocity()).magnitude();
        // Light speed is under 10^9 m/s, so this stays in single digits.
        #[allow(clippy::cast_possible_truncation)]
        let dm = if speed < JUMP_SPEED_FIRST_DM {
          0
        } else {
          -((speed / JUMP_SPEED_FIRST_DM).log10().floor().min(100.0) as i16 + 1)
        };
        JumpSpeed {
          star: star.get_name().to_string(),
          speed,
          dm,
        }
      })
  }

  /// Each jump-capable ship's speed relative to the nearest star and the
  /// jump DM it gives, by her name: worked out as the world is sent, for her
  /// crew to see before they try, and never stored.
  fn jump_speeds(&self) -> std::collections::BTreeMap<String, JumpSpeed> {
    self
      .ships
      .values()
      .filter_map(|ship| {
        (ship.design.jump > 0)
          .then(|| self.jump_speed(ship.get_position(), ship.get_velocity()))
          .flatten()
          .map(|speed| (ship.get_name().to_string(), speed))
      })
      .collect()
  }

  /// Process a jump engineer action. Returns the result plus a flag indicating
  /// whether the ship actually jumped (so the caller can remove it from
  /// `self.ships` once iteration finishes).
  ///
  /// Mechanics: requires `can_jump == true` and enough fuel. Engineering check
  /// is `2d6 + engineering_jump + boost − 6`. Pass = clean jump. Fail = misjump
  /// (the ship still leaves the system but flagged as `critical_failure`).
  /// If preconditions aren't met the ship doesn't jump at all (`success: false`,
  /// no critical failure).
  fn process_jump(
    &mut self, ship_name: &str, engineer: usize, boost: i16, rng: &mut dyn RngCore,
  ) -> (EngineerActionResult, bool) {
    let ship = self.ships.get(ship_name).unwrap();
    let action = ShipAction::Jump { engineer };

    let stations_down: Vec<String> = [BridgeStation::Astrogation, BridgeStation::Computer]
      .into_iter()
      .filter(|station| !ship.station_working(*station))
      .map(|station| station.to_string())
      .collect();
    if !stations_down.is_empty() {
      return (
        EngineerActionResult {
          ship_name: ship_name.to_string(),
          action,
          success: false,
          check: 0,
          target: 0,
          message: format!("%s cannot jump: its {} station is out.", stations_down.join(" and ")),
          roll: None,
          critical_failure: false,
        },
        false,
      );
    }

    // Fuel is a tenth of the tonnage per jump number, so a ship short of a
    // full tank still jumps -- just not as far.
    let jump_range = ship.jump_range_available();
    if !ship.can_jump() || jump_range == 0 {
      let reason = if jump_range == 0 {
        format!(
          "only {} tons of fuel aboard and a jump-1 needs {}",
          ship.current_fuel,
          ship.fuel_per_jump_number()
        )
      } else {
        "not clear of gravity wells, or the drive has no power".to_string()
      };
      return (
        EngineerActionResult {
          ship_name: ship_name.to_string(),
          action,
          success: false,
          check: 0,
          target: 0,
          message: format!("%s cannot jump: {reason}."),
          roll: None,
          critical_failure: false,
        },
        false,
      );
    }
    let short_jump = jump_range < ship.current_jump;

    let skill = ship.get_crew().engineer_at(engineer).jump;
    let crew = ship.crew_dm();
    let speed = self.jump_speed_dm(ship.get_position(), ship.get_velocity());

    let target: u8 = 6;
    let (total, check) = engineer_check(
      roll_dice(2, rng),
      &[
        ("engineering (j-drive)", i16::from(skill)),
        ("captain", boost.max(0)),
        ("crew", crew),
        ("speed", speed),
      ],
      target,
    );

    if total >= target {
      (
        EngineerActionResult {
          ship_name: ship_name.to_string(),
          action,
          success: true,
          check: total,
          target,
          message: if short_jump {
            format!("%s jumps successfully: jump-{jump_range} on the fuel aboard.")
          } else {
            "%s jumps successfully.".to_string()
          },
          roll: Some(check.clone()),
          critical_failure: false,
        },
        true,
      )
    } else {
      (
        EngineerActionResult {
          ship_name: ship_name.to_string(),
          action,
          success: false,
          check: total,
          target,
          message: "%s jump check: misjumps! Ship is lost in jump space.".to_string(),
          roll: Some(check.clone()),
          critical_failure: true,
        },
        true,
      )
    }
  }

  /// Process an overload drive engineer action.
  ///
  /// # Arguments
  /// * `ship_name` - The name of the ship performing the action.
  /// * `crits` - Receives the critical hit a critical failure does to the drive.
  /// * `rng` - The random number generator to use.
  ///
  /// # Returns
  /// The result of the overload drive action.
  fn process_overload_drive(
    &mut self, ship_name: &str, engineer: usize, boost: i16, crits: &mut Vec<EffectMsg>, rng: &mut dyn RngCore,
  ) -> EngineerActionResult {
    let ship = self.ships.get_mut(ship_name).unwrap();
    let skill = ship.get_crew().engineer_at(engineer).maneuver;
    let crew = ship.crew_dm();
    let target: u8 = 10;
    // "This check suffers a cumulative DM-2 each time it is attempted after
    // the first" (Core Rulebook p. 171). The penalty only comes off with 1D
    // hours of maintenance, which is not something done mid-fight.
    let attempts = ship.overload_drive_attempts;
    let (total, check) = engineer_check(
      roll_dice(2, rng),
      &[
        ("engineering (m-drive)", i16::from(skill)),
        ("captain", boost.max(0)),
        ("repeated overloads", -2 * i16::from(attempts)),
        ("crew", crew),
      ],
      target,
    );
    ship.overload_drive_attempts = attempts.saturating_add(1);

    let action = ShipAction::OverloadDrive { engineer };

    if total >= target {
      // House rule: the overload holds for the Effect of the check in rounds,
      // and an Effect of 0 still buys one. The book gives a single round,
      // which made a hard check worth very little.
      let rounds = (total - target).saturating_add(1);
      ship.set_temporary_maneuver(1, rounds);
      EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: true,
        check: total,
        target,
        message: format!("%s maneuver drive overload: success, +1 thrust for {rounds} round(s)."),
        roll: Some(check.clone()),
        critical_failure: false,
      }
    } else if total <= 4 {
      // Critical failure (fail by 6+) - apply crit to maneuver drive
      crits.append(&mut apply_crit(1, ShipSystem::Maneuver, ship, rng));
      EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: false,
        check: total,
        target,
        message: "%s maneuver drive overload: critical failure, drive damaged.".to_string(),
        roll: Some(check.clone()),
        critical_failure: true,
      }
    } else {
      // Normal failure
      EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: false,
        check: total,
        target,
        message: "%s maneuver drive overload: failed.".to_string(),
        roll: Some(check.clone()),
        critical_failure: false,
      }
    }
  }

  /// Process an overload plant engineer action.
  ///
  /// # Arguments
  /// * `ship_name` - The name of the ship performing the action.
  /// * `crits` - Receives the critical hit a critical failure does to the plant.
  /// * `rng` - The random number generator to use.
  ///
  /// # Returns
  /// The result of the overload plant action.
  fn process_overload_plant(
    &mut self, ship_name: &str, engineer: usize, boost: i16, crits: &mut Vec<EffectMsg>, rng: &mut dyn RngCore,
  ) -> EngineerActionResult {
    let ship = self.ships.get_mut(ship_name).unwrap();
    let skill = ship.get_crew().engineer_at(engineer).power;
    let crew = ship.crew_dm();
    let target: u8 = 10;
    // The same cumulative DM-2 the drive takes, for the same reason.
    let attempts = ship.overload_plant_attempts;
    let (total, check) = engineer_check(
      roll_dice(2, rng),
      &[
        ("engineering (power)", i16::from(skill)),
        ("captain", boost.max(0)),
        ("repeated overloads", -2 * i16::from(attempts)),
        ("crew", crew),
      ],
      target,
    );
    ship.overload_plant_attempts = attempts.saturating_add(1);

    let action = ShipAction::OverloadPlant { engineer };

    if total >= target {
      // Same house rule as the drive: Effect in rounds, minimum one.
      let rounds = (total - target).saturating_add(1);
      ship.set_temporary_power_multiplier(1.1, rounds);
      EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: true,
        check: total,
        target,
        message: format!("%s power plant overload: success, +10% power for {rounds} round(s)."),
        roll: Some(check.clone()),
        critical_failure: false,
      }
    } else if total <= 4 {
      // Critical failure (fail by 6+) - apply crit to powerplant
      crits.append(&mut apply_crit(1, ShipSystem::Powerplant, ship, rng));
      EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: false,
        check: total,
        target,
        message: "%s power plant overload: critical failure, plant damaged.".to_string(),
        roll: Some(check.clone()),
        critical_failure: true,
      }
    } else {
      // Normal failure
      EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: false,
        check: total,
        target,
        message: "%s power plant overload: failed.".to_string(),
        roll: Some(check.clone()),
        critical_failure: false,
      }
    }
  }

  /// Power a system down, or bring it back up (Core Rulebook p. 171).
  ///
  /// Shutting down takes an Engineer (power) check; the book asks for one and
  /// gives no target number, so it uses the same Average (8+) every other
  /// engineering job here does. Bringing a system back takes the round but no
  /// check -- it is switching it on, not nursing it.
  fn process_set_power(
    &mut self, ship_name: &str, system: PowerSystem, online: bool, engineer: usize, boost: i16, rng: &mut dyn RngCore,
  ) -> EngineerActionResult {
    let action = ShipAction::SetPower {
      system,
      online,
      engineer,
    };
    let ship = self.ships.get_mut(ship_name).unwrap();

    // Basic ship systems cannot be switched off, but High Guard p. 17 lets a
    // desperate crew run them at half. `online` says which way: off means
    // half, on means back to full. Throwing that switch is a breaker, not a
    // repair, so it takes the engineer's round but no check.
    if system == PowerSystem::Basic {
      ship.set_basic_power_halved(!online);
      let spare = ship.power_spare();
      let state = if online {
        "back to full power"
      } else {
        "at half power -- life support, gravity and heat"
      };
      return EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: true,
        check: 0,
        target: 0,
        message: format!("%s runs basic ship systems {state}.{}", power_note(spare)),
        roll: None,
        critical_failure: false,
      };
    }

    let label = ship
      .power_lines()
      .into_iter()
      .find(|line| line.system == system)
      .map_or_else(|| format!("{system:?}"), |line| line.label);

    if online {
      ship.set_online(system, true);
      let spare = ship.power_spare();
      return EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: true,
        check: 0,
        target: 0,
        message: format!("%s brings {label} back online.{}", power_note(spare)),
        roll: None,
        critical_failure: false,
      };
    }

    let skill = ship.get_crew().engineer_at(engineer).power;
    let crew = ship.crew_dm();
    let target: u8 = 8;
    let (total, check) = engineer_check(
      roll_dice(2, rng),
      &[
        ("engineering (power)", i16::from(skill)),
        ("captain", boost.max(0)),
        ("crew", crew),
      ],
      target,
    );

    if total >= target {
      ship.set_online(system, false);
      let spare = ship.power_spare();
      EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: true,
        check: total,
        target,
        message: format!("%s powers down {label}: offline.{}", power_note(spare)),
        roll: Some(check.clone()),
        critical_failure: false,
      }
    } else {
      EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: false,
        check: total,
        target,
        message: format!("%s powers down {label}: failed, it stays online."),
        roll: Some(check.clone()),
        critical_failure: false,
      }
    }
  }

  /// A repair the computer runs through the ship's drones.
  ///
  /// The drones "are considered to have an Engineer skill level of 1 ... in
  /// all specialities for the Repair System action alone" (Core Rulebook
  /// p. 159), so this is a skill-1 attempt that costs no one their action --
  /// and it is why a ship with its engineer dead can still put itself back
  /// together, slowly.
  ///
  /// # Arguments
  /// * `ship_name` - The name of the ship performing the action.
  /// * `system` - The ship system to repair.
  /// * `rng` - The random number generator to use.
  ///
  /// # Returns
  /// The result of the repair action.
  fn process_computer_repair(
    &mut self, ship_name: &str, system: ShipSystem, rng: &mut dyn RngCore,
  ) -> EngineerActionResult {
    self.repair_attempt(ship_name, system, None, 0, 0, rng)
  }

  /// The best pair of hands aboard for flying the repair drones.
  ///
  /// Whoever has the most Electronics (remote ops), held to the drones' own
  /// rating of 1 (Core Rulebook p. 159). A crew that says nothing is rated 0
  /// at it, as it is at every other engineering skill.
  fn drone_repair_dm(&self, ship_name: &str) -> i16 {
    self.ships.get(ship_name).map_or(0, |ship| {
      let crew = ship.get_crew().clone();
      (0..crew.engineer_count().max(1))
        .map(|index| crew.engineer_at(index).drone_repair_dm())
        .max()
        .unwrap_or(0)
    })
  }

  fn process_repair(
    &mut self, ship_name: &str, system: ShipSystem, engineer: usize, boost: i16, auto_repair: u8, rng: &mut dyn RngCore,
  ) -> EngineerActionResult {
    self.repair_attempt(ship_name, system, Some(engineer), boost, auto_repair, rng)
  }

  /// One attempt at putting a system right, by a crewman or by the computer.
  ///
  /// `engineer` is `None` when the ship's drones are doing it on their own.
  fn repair_attempt(
    &mut self, ship_name: &str, system: ShipSystem, engineer: Option<usize>, boost: i16, auto_repair: u8,
    rng: &mut dyn RngCore,
  ) -> EngineerActionResult {
    let action = engineer.map_or(ShipAction::ComputerRepair { system }, |engineer| ShipAction::Repair {
      system,
      engineer,
    });

    // Only equipment can be fixed in a fight (house rule, FAQ.md).
    if !system.repairable() {
      return EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: false,
        check: 0,
        target: 0,
        message: format!("%s cannot repair {} damage in a fight.", format!("{system:?}").to_lowercase()),
        roll: None,
        critical_failure: false,
      };
    }

    // Read before borrowing the ship to change her, since it reads the crew through the map.
    let drone_dm = if engineer.is_none() {
      self.drone_repair_dm(ship_name)
    } else {
      0
    };

    let ship = self.ships.get_mut(ship_name).unwrap();

    // Engineering for the drives and the power plant; Mechanic for the rest
    // of the ship's equipment. A drone run brings whoever is flying them,
    // held to the drones' own rating.
    let (skill, skill_name): (i16, &str) = match engineer {
      None => (drone_dm, "repair drones (remote ops)"),
      Some(engineer) => {
        let engineer = ship.get_crew().engineer_at(engineer);
        match system {
          ShipSystem::Jump => (i16::from(engineer.jump), "engineering (j-drive)"),
          ShipSystem::Powerplant => (i16::from(engineer.power), "engineering (power)"),
          ShipSystem::Weapon | ShipSystem::Sensors | ShipSystem::Bridge => (i16::from(engineer.mechanic), "mechanic"),
          _ => (i16::from(engineer.maneuver), "engineering (m-drive)"),
        }
      }
    };

    // Get current crit level for the system
    let crit_level = ship.crit_level[system as usize];

    // Get repair bonus if last_repair_component matches this system
    let repair_bonus = if ship.get_last_repair_component() == Some(system) {
      ship.get_repair_bonus()
    } else {
      ship.set_repair_bonus(0);
      0
    };

    // Points of the Auto-Repair pool the crew put on this attempt.
    let drones = auto_repair;

    let target: u8 = 8;
    let (total, check) = engineer_check(
      roll_dice(2, rng),
      &[
        (skill_name, skill),
        ("earlier attempts", i16::from(repair_bonus)),
        ("captain", boost.max(0)),
        ("damage", -i16::from(crit_level)),
        ("auto-repair", i16::from(drones)),
        // The drones carry no crew DM; an engineer does.
        ("crew", if engineer.is_some() { ship.crew_dm() } else { 0 }),
      ],
      target,
    );

    if total >= target {
      // Success - reduce crit level by 1
      if ship.crit_level[system as usize] > 0 {
        ship.crit_level[system as usize] -= 1;
      }
      ship.set_repair_bonus(0);
      ship.set_last_repair_component(Some(system));
      // Give back what the severity just repaired had taken: thrust, power,
      // jump, sensors, a weapon mount, a bridge station. Lowering the number
      // alone left a ship with its drive repaired and no thrust.
      let level = ship.crit_level[system as usize];
      let restored = ship.undo_damage(system, level);
      let station = if restored.is_empty() {
        String::new()
      } else {
        format!(" Restored: {}.", restored.join(", "))
      };
      EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: true,
        check: total,
        target,
        message: format!("%s repair {system:?}: repaired.{station}"),
        roll: Some(check.clone()),
        critical_failure: false,
      }
    } else {
      // Failure - increment repair bonus
      let current_bonus = ship.get_repair_bonus();
      ship.set_repair_bonus(current_bonus.saturating_add(1));
      ship.set_last_repair_component(Some(system));
      EngineerActionResult {
        ship_name: ship_name.to_string(),
        action,
        success: false,
        check: total,
        target,
        message: format!("%s repair {system:?}: failed."),
        roll: Some(check.clone()),
        critical_failure: false,
      }
    }
  }
}

/// Moves every planet along its orbit for one turn, each after the body it goes
/// round, so that a moon keeps its place beside its planet. A planet with no
/// primary stays where it is.
///
/// # Arguments
/// * `planets` - The planets, by name.
fn move_planets(planets: &mut BTreeMap<String, Planet>) {
  let mut order: Vec<(usize, String)> = planets
    .keys()
    .map(|name| (primaries_above(planets, name), name.clone()))
    .collect();
  order.sort_unstable();
  for (_, name) in order {
    // Out of the map while it moves, so that its primary can be read from there.
    if let Some(mut planet) = planets.remove(&name) {
      planet.update(planet.primary.as_ref().and_then(|primary| planets.get(primary)));
      planets.insert(name, planet);
    }
  }
}

/// How many bodies a planet goes round, directly or through its primary: 0
/// for a star, 1 for its planets and 2 for their moons.
///
/// # Arguments
/// * `planets` - The planets, by name.
/// * `name` - The planet to count for.
///
/// # Returns
/// The count, which is never more than the number of planets.
fn primaries_above(planets: &BTreeMap<String, Planet>, name: &str) -> usize {
  std::iter::successors(planets.get(name), |planet| planets.get(planet.primary.as_ref()?))
    .take(planets.len() + 1)
    .count()
    .saturating_sub(1)
}

use std::fmt::{Display, Error, Formatter};
impl std::fmt::Debug for Entities {
  fn fmt(&self, f: &mut Formatter<'_>) -> std::result::Result<(), Error> {
    (self as &dyn Display).fmt(f)
  }
}

impl std::fmt::Display for Entities {
  fn fmt(&self, f: &mut Formatter<'_>) -> std::result::Result<(), Error> {
    if self.ships.values().len() + self.missiles.values().len() + self.planets.values().len() == 0 {
      write!(f, "Entities {{}}")?;
      return Ok(());
    }

    writeln!(f, "Entities {{")?;
    for ship in self.ships.values() {
      writeln!(f, "  {ship:?},")?;
    }
    for missile in self.missiles.values() {
      writeln!(f, "  {missile:?},")?;
    }
    for planet in self.planets.values() {
      writeln!(f, "  {planet:?},")?;
    }
    write!(f, "}}")?;
    Ok(())
  }
}

// If we ever clone Entities (almost always for testing) we want it to be deep!
// Production wire-path code should call [`Entities::deep_copy`] directly so
// inconsistent state surfaces as a `Result::Err` instead of a panic. This
// `Clone` impl keeps tests + scenario-reset terse, but it WILL panic if the
// source names a planet's primary or a missile's target that is not there.
impl Clone for Entities {
  fn clone(&self) -> Self {
    self
      .deep_copy()
      .expect("Entities::clone: dangling reference; call deep_copy() directly to handle the error")
  }
}

/// The world as clients are sent it: what [`Entities`] holds, with what the
/// server works out for display added.
#[derive(Serialize, TS)]
struct WireEntities<'a> {
  metadata: &'a MetaData,
  filename: &'a str,
  round: u32,
  ships: Vec<Ship>,
  missiles: Vec<Missile>,
  planets: Vec<WirePlanet>,
  actions: ShipActionList,
  #[serde(skip_serializing_if = "<[Departure]>::is_empty")]
  #[ts(optional, as = "Option<_>")]
  departed: &'a [Departure],
  /// Ships held back from play. Only a referee is sent them.
  #[serde(skip_serializing_if = "<[Ship]>::is_empty")]
  #[ts(optional, as = "Option<_>")]
  reserves: &'a [Ship],
  /// What gravity is doing to each ship near a body, by her name.
  #[serde(skip_serializing_if = "BTreeMap::is_empty")]
  #[ts(optional, as = "Option<_>")]
  gravity: BTreeMap<String, GravityReport>,
  /// Where each ship will be at the end of next turn, by her name.
  #[serde(skip_serializing_if = "BTreeMap::is_empty")]
  #[ts(optional, as = "Option<_>")]
  next_turn: BTreeMap<String, NextTurn>,
  /// Each ship whose plan runs her into a body in the next few turns.
  #[serde(skip_serializing_if = "BTreeMap::is_empty")]
  #[ts(optional, as = "Option<_>")]
  collisions: BTreeMap<String, CollisionWarning>,
  /// Each jump-capable ship's speed relative to the nearest star, and
  /// the jump DM it gives.
  #[serde(skip_serializing_if = "BTreeMap::is_empty")]
  #[ts(optional, as = "Option<_>")]
  jump_speed: BTreeMap<String, JumpSpeed>,
}

/// A planet with the rings a client draws round it, which are worked out
/// from its mass as it is sent rather than kept with it.
#[derive(Serialize, TS)]
#[ts(rename = "Planet")]
struct WirePlanet {
  #[serde(flatten)]
  planet: Planet,
  #[serde(flatten)]
  wells: GravityWells,
}

impl Serialize for Entities {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: Serializer,
  {
    let bodies = self.bodies_now();
    let gravity = self.gravity_reports(&bodies);
    let next_turn = self.next_turns(&bodies);
    let collisions = self.collision_warnings(&bodies);

    let mut entities = WireEntities {
      metadata: &self.metadata,
      filename: &self.filename,
      round: self.round,
      departed: &self.departed,
      reserves: &self.reserves,
      // What each carrier's deck can do is worked out as the world goes out,
      // so a console or an AI reads it rather than deriving it.
      ships: self
        .ships
        .values()
        .map(|s| {
          let mut ship = s.clone();
          ship.flight_deck = ship.flight_deck();
          ship
        })
        .collect::<Vec<Ship>>(),
      missiles: self.missiles.values().cloned().collect::<Vec<Missile>>(),
      planets: self
        .planets
        .values()
        .map(|p| {
          let planet = p.clone();
          let wells = planet.gravity_wells();
          WirePlanet { planet, wells }
        })
        .collect::<Vec<WirePlanet>>(),
      actions: self.actions.clone(),
      gravity,
      next_turn,
      collisions,
      jump_speed: self.jump_speeds(),
    };

    //The following sort_by is not necessary and adds inefficiency BUT ensures we serialize each item in the same order
    //each time. This makes writing tests a lot easier!
    entities.ships.sort_by(|a, b| a.get_name().cmp(b.get_name()));
    entities.missiles.sort_by(|a, b| a.get_name().cmp(b.get_name()));
    entities.planets.sort_by(|a, b| a.planet.get_name().cmp(b.planet.get_name()));
    entities.actions.sort_by_key(|a| a.0.clone());

    entities.serialize(serializer)
  }
}

fn first_round() -> u32 {
  1
}

// Reads a scenario file, and the world as the server sends it: the AI service reads that.
impl<'de> Deserialize<'de> for Entities {
  fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
  where
    D: Deserializer<'de>,
  {
    #[derive(Deserialize)]
    struct Entities {
      #[serde(default)]
      ships: Vec<Ship>,
      #[serde(default)]
      missiles: Vec<Missile>,
      #[serde(default)]
      planets: Vec<Planet>,
      #[serde(default)]
      actions: ShipActionList,
      #[serde(default)]
      metadata: MetaData,
      #[serde(default = "first_round")]
      round: u32,
      #[serde(default)]
      departed: Vec<Departure>,
    }

    let guts = Entities::deserialize(deserializer)?;
    // A ship held in reserve is out of play: she goes on the referee's list,
    // not the plot, and cannot also start aboard a carrier.
    let (reserves, ships): (Vec<Ship>, Vec<Ship>) = guts.ships.into_iter().partition(|ship| ship.reserve);
    if let Some(both) = reserves.iter().find(|ship| ship.aboard.is_some()) {
      return Err(serde::de::Error::custom(format!(
        "{} is held in reserve and aboard a carrier; a reserve starts in space",
        both.get_name()
      )));
    }
    // A ship that starts aboard a carrier (`aboard`) is listed at the top
    // level of the file for the author's sake, and goes into the carrier's
    // berths here, so the world opens with her off the plot.
    if let Some(clash) = reserves
      .iter()
      .find(|reserve| ships.iter().any(|ship| ship.get_name() == reserve.get_name()))
    {
      return Err(serde::de::Error::custom(format!(
        "{} is both in play and held in reserve",
        clash.get_name()
      )));
    }
    let (boarding, mut ships): (Vec<Ship>, Vec<Ship>) = ships.into_iter().partition(|ship| ship.aboard.is_some());
    for craft in boarding {
      let carrier = craft.aboard.clone().unwrap_or_default();
      let Some(host) = ships.iter_mut().find(|ship| ship.get_name() == carrier) else {
        return Err(serde::de::Error::custom(format!(
          "{} is aboard {carrier}, which is no ship in the scenario (or is itself aboard something)",
          craft.get_name()
        )));
      };
      if !host.is_carrier() {
        return Err(serde::de::Error::custom(format!(
          "{} is aboard {carrier}, which has no docking space or hangar",
          craft.get_name()
        )));
      }
      host.embarked.push(craft);
    }
    Ok(crate::entity::Entities {
      ships: ships.into_iter().map(|e| (e.get_name().to_string(), e)).collect(),
      missiles: guts.missiles.into_iter().map(|e| (e.get_name().to_string(), e)).collect(),
      planets: guts.planets.into_iter().map(|e| (e.get_name().to_string(), e)).collect(),
      next_missile_id: 0,
      actions: guts.actions,
      metadata: guts.metadata,
      // Scenario files don't carry their own basename; load_from_file populates it.
      filename: String::new(),
      round: guts.round,
      departed: guts.departed,
      wrecks: Vec::new(),
      launchers: BTreeMap::new(),
      jumped: Vec::new(),
      reserves,
      former_disguises: BTreeMap::new(),
    })
  }
}

#[cfg(test)]
mod tests {
  use crate::ship::{WeaponMount, WeaponType};
  use crate::software::Software;

  /// The launcher every pre-torpedo test implicitly assumed: a single missile rack.
  fn test_missile_weapon() -> Weapon {
    Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 1)
  }

  use super::*;
  use crate::crew::{Crew, Skills};
  use crate::debug;
  use crate::ship::{
    config_test_ship_templates, config_test_ship_templates_locked, get_ship_template, get_ship_templates_snapshot,
    lock_ship_templates_for_test, replace_ship_templates, ShipDesignTemplate, ShipTemplateTable,
  };
  use assert_json_diff::assert_json_eq;
  use cgmath::assert_relative_eq;
  use cgmath::{Vector2, Zero};
  use rand::rngs::{mock::StepRng, SmallRng};
  use rand::SeedableRng;

  /// An entities value as a client receives it, less what the server works out
  /// for display as it sends it (the gravity on each ship, and where each will
  /// be next turn): those have their own tests, and these compare game state.
  fn sent_state<T: serde::Serialize>(entities: &T) -> serde_json::Value {
    let mut value = serde_json::to_value(entities).unwrap();
    if let Some(map) = value.as_object_mut() {
      map.remove("gravity");
      map.remove("next_turn");
    }
    value
  }

  use serde_json::json;
  use std::fs;
  use std::time::{SystemTime, UNIX_EPOCH};

  struct ShipTemplateRestoreGuard(ShipTemplateTable);

  impl Drop for ShipTemplateRestoreGuard {
    fn drop(&mut self) {
      replace_ship_templates(self.0.clone());
    }
  }

  #[test_log::test]
  fn test_entities_display_and_debug() -> Result<(), String> {
    let mut entities = Entities::new();

    // Add a ship
    entities.add_ship(
      String::from("Ship1"),
      Vec3::new(1.0, 2.0, 3.0),
      Vec3::zero(),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );

    // Add another ship
    entities.add_ship(
      String::from("Ship2"),
      Vec3::new(4.0, 5.0, 6.0),
      Vec3::zero(),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );

    // Add a planet
    entities.add_planet(
      String::from("Planet1"),
      Vec3::new(4.0, 5.0, 6.0),
      String::from("blue"),
      None,
      6371e3,
      5.97e24,
      vec![],
    )?;

    // Launch a missile
    entities.launch_missile("Ship1", "Ship2", test_missile_weapon(), 1).unwrap();

    // Test Display trait
    let display_output = format!("{entities}");
    assert!(display_output.contains("Ship1"));
    assert!(display_output.contains("Planet1"));
    assert!(display_output.contains("Ship2"));
    assert!(display_output.contains("Ship1::Ship2::0"));

    // Test Debug trait
    let debug_output = format!("{entities:?}");
    assert_eq!(display_output, debug_output, "Display and Debug outputs should be identical");

    // Test empty Entities
    let empty_entities = Entities::new();
    assert_eq!(
      format!("{empty_entities}"),
      "Entities {}",
      "Empty Entities should display as 'Entities {{}}'"
    );
    assert_eq!(
      format!("{empty_entities:?}"),
      "Entities {}",
      "Empty Entities should debug as 'Entities {{}}'"
    );

    Ok(())
  }

  #[test_log::test]
  fn test_add_ship() {
    let _ = pretty_env_logger::try_init();
    let mut entities = Entities::new();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship(
      String::from("Ship1"),
      Vec3::new(1.0, 2.0, 3.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities.add_ship(
      String::from("Ship2"),
      Vec3::new(4.0, 5.0, 6.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities.add_ship(
      String::from("Ship3"),
      Vec3::new(7.0, 8.0, 9.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );

    assert_eq!(entities.ships.get("Ship1").unwrap().get_name(), "Ship1");
    assert_eq!(entities.ships.get("Ship2").unwrap().get_name(), "Ship2");
    assert_eq!(entities.ships.get("Ship3").unwrap().get_name(), "Ship3");
  }

  #[test_log::test]
  fn test_rename_ship_and_planet() {
    let _ = pretty_env_logger::try_init();
    let mut entities = Entities::new();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship(
      String::from("Ship1"),
      Vec3::new(1.0, 2.0, 3.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities.add_ship(
      String::from("Ship2"),
      Vec3::new(4.0, 5.0, 6.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities
      .add_planet(
        String::from("Star"),
        Vec3::zero(),
        String::from("yellow"),
        None,
        1.0e9,
        2.0e30,
        Vec::new(),
      )
      .unwrap();
    entities
      .add_planet(
        String::from("Planet1"),
        Vec3::new(1.0e11, 0.0, 0.0),
        String::from("blue"),
        Some(String::from("Star")),
        6.4e6,
        6.0e24,
        Vec::new(),
      )
      .unwrap();

    // Mark the ship, so that a rename which built a new one would show.
    entities.ships.get_mut("Ship1").unwrap().current_hull = 1;

    // Happy path: rename Ship1 → Buccaneer.
    entities.rename("Ship1", "Buccaneer").unwrap();
    assert!(!entities.ships.contains_key("Ship1"), "Old key should be gone");
    let renamed = entities.ships.get("Buccaneer").expect("New key should exist");
    assert_eq!(renamed.get_name(), "Buccaneer");
    assert_eq!(renamed.current_hull, 1, "Should keep the ship's state");

    // Happy path planet rename also rewrites child planet's `primary`.
    entities.rename("Star", "Sol").unwrap();
    assert!(!entities.planets.contains_key("Star"));
    assert_eq!(entities.planets.get("Sol").unwrap().get_name(), "Sol");
    assert_eq!(entities.planets.get("Planet1").unwrap().primary.as_deref(), Some("Sol"));

    // No-op when current == new.
    assert!(entities.rename("Buccaneer", "Buccaneer").is_ok());

    // Whitespace-only new name.
    assert!(entities.rename("Buccaneer", "   ").is_err());

    // Collision with an existing ship.
    assert!(entities.rename("Buccaneer", "Ship2").is_err());

    // Collision with an existing planet.
    assert!(entities.rename("Ship2", "Sol").is_err());

    // Missing entity.
    assert!(entities.rename("DoesNotExist", "Anything").is_err());
  }

  #[test_log::test]
  fn test_update_all() {
    let _ = pretty_env_logger::try_init();
    let mut rng = SmallRng::seed_from_u64(0);

    let mut entities = Entities::new();
    let design = Arc::new(ShipDesignTemplate::default());

    // Create entities with random positions and names
    entities.add_ship(
      String::from("Ship1"),
      Vec3::new(1000.0, 2000.0, 3000.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities.add_ship(
      String::from("Ship2"),
      Vec3::new(4000.0, 5000.0, 6000.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities.add_ship(
      String::from("Ship3"),
      Vec3::new(7000.0, 8000.0, 9000.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );

    // Assign random accelerations to entities
    let acceleration1 = Vec3::new(1.0, 1.0, 1.0) * G;
    let acceleration2 = Vec3::new(2.0, 1.0, -2.0) * G;
    let acceleration3 = Vec3::new(-1.0, -1.0, -0.0) * G;
    entities
      .set_flight_plan("Ship1", &FlightPlan::new((acceleration1, 50000).into(), None))
      .unwrap();
    entities
      .set_flight_plan("Ship2", &FlightPlan::new((acceleration2, 50000).into(), None))
      .unwrap();
    entities
      .set_flight_plan("Ship3", &FlightPlan::new((acceleration3, 50000).into(), None))
      .unwrap();

    // Update the entities a few times
    let ship_snapshot = entities.ship_deep_copy();
    entities.update_all(&ship_snapshot, &BoostMap::default(), &mut rng);
    let ship_snapshot = entities.ship_deep_copy();
    entities.update_all(&ship_snapshot, &BoostMap::default(), &mut rng);
    let ship_snapshot = entities.ship_deep_copy();
    entities.update_all(&ship_snapshot, &BoostMap::default(), &mut rng);

    // Validate the new positions for each entity
    let expected_position1 = Vec3::new(5_720_442.4, 5_721_442.4, 5_722_442.4);
    let expected_position2 = Vec3::new(11_442_884.8, 5_724_442.4, -11_432_884.8);
    let expected_position3 = Vec3::new(-5_712_442.4, -5_711_442.4, 9000.0);
    assert_relative_eq!(
      entities.ships.get("Ship1").unwrap().get_position(),
      expected_position1,
      epsilon = 1e-7
    );
    assert_relative_eq!(
      entities.ships.get("Ship2").unwrap().get_position(),
      expected_position2,
      epsilon = 1e-7
    );
    assert_relative_eq!(
      entities.ships.get("Ship3").unwrap().get_position(),
      expected_position3,
      epsilon = 1e-7
    );
  }

  #[test_log::test]
  fn test_entities_check_references() -> Result<(), String> {
    let mut entities = Entities::new();
    let design = Arc::new(ShipDesignTemplate::default());

    // Test 1: Empty entities should be valid
    assert!(entities.check_references().is_ok(), "Empty entities should be valid");

    // Test 2: Add a valid planet
    entities.add_planet(
      String::from("Sun"),
      Vec3::zero(),
      String::from("yellow"),
      None,
      6.96e8,
      1.989e30,
      vec![],
    )?;
    assert!(
      entities.check_references().is_ok(),
      "Entities with a single valid planet should be valid"
    );

    // Test 3: Add a valid ship
    entities.add_ship(
      String::from("Ship1"),
      Vec3::new(1.0, 2.0, 3.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    assert!(
      entities.check_references().is_ok(),
      "Entities with a valid planet and ship should be valid"
    );

    // Test 4: Add a second ship
    entities.add_ship(
      String::from("Ship2"),
      Vec3::new(4.0, 5.0, 6.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    assert!(
      entities.check_references().is_ok(),
      "Entities with a valid planet and two ships should be valid"
    );

    // Test 5: Add a valid missile
    entities.launch_missile("Ship1", "Ship2", test_missile_weapon(), 1).unwrap();
    assert!(
      entities.check_references().is_ok(),
      "Entities with a valid planet, two ships, and missile should be valid"
    );

    // Test 6: A planet whose primary is not in play
    {
      let mut stray = Planet::new(
        String::from("InvalidPlanet2"),
        Vec3::new(7.0, 8.0, 9.0),
        String::from("red"),
        6371e3,
        5.97e24,
        entities.planets.get("Sun"),
      );
      stray.primary = Some(String::from("Nowhere"));
      entities.planets.insert(String::from("InvalidPlanet2"), stray);
    }
    assert!(
      entities.check_references().is_err(),
      "Entities with a planet round an unknown primary should be invalid"
    );

    // Test 7: Give it a primary that is
    entities.planets.get_mut("InvalidPlanet2").unwrap().primary = Some(String::from("Sun"));
    entities.check_references()?;

    // Test 8: A planet cannot go round itself
    entities.planets.get_mut("InvalidPlanet2").unwrap().primary = Some(String::from("InvalidPlanet2"));
    assert!(
      entities.check_references().is_err(),
      "Entities with a planet round itself should be invalid"
    );

    let mut entities = Entities::new();
    let design = Arc::new(ShipDesignTemplate::default());

    entities.add_ship(
      String::from("Ship1"),
      Vec3::new(300.0, 200.0, 300.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );

    entities.add_ship(
      String::from("Ship2"),
      Vec3::new(800.0, 500.0, 300.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities.launch_missile("Ship1", "Ship2", test_missile_weapon(), 1).unwrap();
    // Test 9: A missile whose target is not in play
    entities.missiles.get_mut("Ship1::Ship2::0").unwrap().target = String::from("Nobody");
    assert!(
      entities.check_references().is_err(),
      "Entities with a missile at an unknown target should be invalid"
    );
    // Test 10: Aim it back at a ship that is
    entities.missiles.get_mut("Ship1::Ship2::0").unwrap().target = String::from("Ship2");
    entities.check_references()?;

    Ok(())
  }

  #[test_log::test]
  fn test_sun_update() -> Result<(), String> {
    let _ = pretty_env_logger::try_init();
    let mut rng = SmallRng::seed_from_u64(0);

    let mut entities = Entities::new();

    // Create some planets and see if they move.
    entities.add_planet(
      String::from("Sun"),
      Vec3::zero(),
      String::from("blue"),
      None,
      6.371e6,
      6e24,
      vec![],
    )?;

    // Update the planet a few times
    let ship_snapshot = entities.ship_deep_copy();
    entities.update_all(&ship_snapshot, &BoostMap::default(), &mut rng);
    let ship_snapshot = entities.ship_deep_copy();
    entities.update_all(&ship_snapshot, &BoostMap::default(), &mut rng);
    let ship_snapshot = entities.ship_deep_copy();
    entities.update_all(&ship_snapshot, &BoostMap::default(), &mut rng);

    // Validate the position remains the same
    let expected_position = Vec3::new(0.0, 0.0, 0.0);
    assert_eq!(entities.planets.get("Sun").unwrap().get_position(), expected_position);
    Ok(())
  }
  #[test_log::test]
  // TODO: Add test to add a moon.
  fn test_complex_planet_update() -> Result<(), String> {
    const EARTH_RADIUS: f64 = 151.25e9;

    fn check_radius_and_y(pos: Vec3, primary: Vec3, expected_mag: f64, expected_y: f64) -> (bool, bool) {
      const TOLERANCE: f64 = 0.01;
      let radius = pos - primary;
      let radius_2d = Vector2::<f64>::new(radius.x, radius.z);

      debug!(
        "Radius_2d.magnitude(): {:?} vs Expected: {}",
        radius_2d.magnitude(),
        expected_mag
      );
      (
        (radius_2d.magnitude() - expected_mag).abs() / expected_mag < TOLERANCE,
        (radius.y - expected_y).abs() / expected_y < TOLERANCE,
      )
    }

    let _ = pretty_env_logger::try_init();
    let mut rng = SmallRng::seed_from_u64(0);

    let mut entities = Entities::new();

    // Create some planets and see if they move.
    entities.add_planet(
      String::from("Planet1"),
      Vec3::new(EARTH_RADIUS, 2_000_000.0, 0.0),
      String::from("blue"),
      None,
      6.371e6,
      6e24,
      vec![],
    )?;
    entities.add_planet(
      String::from("Planet2"),
      Vec3::new(0.0, 5_000_000.0, EARTH_RADIUS),
      String::from("red"),
      None,
      3e7,
      3e23,
      vec![],
    )?;
    entities.add_planet(
      String::from("Planet3"),
      Vec3::new(EARTH_RADIUS / 2.0_f64.sqrt(), 8000.0, EARTH_RADIUS / 2.0_f64.sqrt()),
      String::from("green"),
      None,
      4e6,
      1e26,
      vec![],
    )?;

    // Update the entities a few times
    entities.update_all(&entities.ship_deep_copy(), &BoostMap::default(), &mut rng);
    entities.update_all(&entities.ship_deep_copy(), &BoostMap::default(), &mut rng);
    entities.update_all(&entities.ship_deep_copy(), &BoostMap::default(), &mut rng);

    // FIXME: This isn't really testing what we want to test.
    // Fix it so we have real primaries and test the distance to those.
    assert_eq!(
      (true, true),
      check_radius_and_y(
        entities.planets.get("Planet1").unwrap().get_position(),
        Vec3::zero(),
        EARTH_RADIUS,
        2_000_000.0
      )
    );
    assert_eq!(
      (true, true),
      check_radius_and_y(
        entities.planets.get("Planet2").unwrap().get_position(),
        Vec3::zero(),
        EARTH_RADIUS,
        5_000_000.0
      )
    );
    assert_eq!(
      (true, true),
      check_radius_and_y(
        entities.planets.get("Planet3").unwrap().get_position(),
        Vec3::zero(),
        EARTH_RADIUS,
        8_000.0
      )
    );

    Ok(())
  }

  // A test of deserializing a planet string.
  #[test_log::test]
  fn test_serialize_planet() {
    let _ = pretty_env_logger::try_init();

    let tst_planet = Planet::new(String::from("Sun"), Vec3::zero(), String::from("yellow"), 7e8, 100.0, None);

    let tst_str = serde_json::to_string(&tst_planet).unwrap();
    assert_eq!(
      tst_str,
      r#"{"name":"Sun","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"color":"yellow","radius":700000000.0,"mass":100.0,"visual_effects":[]}"#
    );

    let mut planet1 = tst_planet.clone();
    planet1.set_name("planet1".to_string());
    let tst_planet_2 = Planet::new(
      String::from("planet2"),
      Vec3 {
        x: 1_000_000_000.0,
        y: 0.0,
        z: 0.0,
      },
      String::from("red"),
      4e6,
      100.0,
      Some(&planet1),
    );

    let tst_str = serde_json::to_string(&tst_planet_2).unwrap();
    assert_eq!(
      tst_str,
      r#"{"name":"planet2","position":[1000000000.0,0.0,0.0],"velocity":[0.0,0.0,2.583215051055564e-9],"color":"red","radius":4000000.0,"mass":100.0,"primary":"planet1","visual_effects":[]}"#
    );

    // A planet off the wire names its primary, and has whatever velocity it was sent with.
    let mut tst_planet_3 = Planet::new(String::from("planet2"), Vec3::zero(), String::from("red"), 4e6, 100.0, None);
    tst_planet_3.primary = Some("planet1".to_string());

    let tst_str = r#"{"name":"planet2","position":[0,0,0],"velocity":[0.0,0.0,0.0],
        "color":"red","radius":4e6,"mass":100.0,"primary":"planet1"}"#;
    let tst_planet_4 = serde_json::from_str::<Planet>(tst_str).unwrap();

    assert_eq!(tst_planet_3, tst_planet_4);
  }

  #[test_log::test]
  fn test_mixed_entities_serialize() -> Result<(), String> {
    // This constant is the radius of the earth's orbit (distance from sun).
    // It is NOT the radius of the earth (6.371e6 m)
    const EARTH_RADIUS: f64 = 151.25e9;

    let mut entities = Entities::new();
    let design = Arc::new(ShipDesignTemplate::default());

    // Create some planets and see if they move.
    entities.add_planet(
      String::from("Planet1"),
      Vec3::new(EARTH_RADIUS, 2_000_000.0, 0.0),
      String::from("blue"),
      None,
      6.371e6,
      5.972e24,
      vec![],
    )?;
    entities.add_planet(
      String::from("Planet2"),
      Vec3::new(0.0, 5_000_000.0, EARTH_RADIUS),
      String::from("red"),
      None,
      3e7,
      3.00e23,
      vec![],
    )?;
    entities.add_planet(
      String::from("Planet3"),
      Vec3::new(EARTH_RADIUS / 2.0_f64.sqrt(), 8000.0, EARTH_RADIUS / 2.0_f64.sqrt()),
      String::from("green"),
      None,
      4e6,
      1e26,
      vec![],
    )?;

    // Create entities with random positions and names
    entities.add_ship(
      String::from("Ship1"),
      Vec3::new(1000.0, 2000.0, 3000.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities.add_ship(
      String::from("Ship2"),
      Vec3::new(4000.0, 5000.0, 6000.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities.add_ship(
      String::from("Ship3"),
      Vec3::new(7000.0, 8000.0, 9000.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );

    // The design's 80 canisters: each sandcaster turret's twenty in it, and
    // the rest in stores.
    let fresh = Ship::new("probe".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    assert_eq!(fresh.aboard().sand, 80);
    let loaded = serde_json::to_value(&fresh.loaded).unwrap();
    let cmp = json!({
    "metadata":{"name":"","description":"","owner":""},
    "filename":"","round":1,
    "ships":[
        {"name":"Ship1","position":[1000.0,2000.0,3000.0],"velocity":[0.0,0.0,0.0],"plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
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
        "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery":[0,0,0,0]},
        "magazine": {"missiles": 0, "torpedoes": 0, "sand": 40},
        "loaded": loaded,
        "dodge_thrust":0,
        "assist_gunners":false,
        "can_jump":false,
        "sensor_locks": [],
        "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        },
        {"name":"Ship2","position":[4000.0,5000.0,6000.0],"velocity":[0.0,0.0,0.0],"plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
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
        "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery":[0,0,0,0]},
        "magazine": {"missiles": 0, "torpedoes": 0, "sand": 40},
        "loaded": loaded,
        "dodge_thrust":0,
        "assist_gunners":false,
        "can_jump":false,
        "sensor_locks": [],
        "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        },
        {"name":"Ship3","position":[7000.0,8000.0,9000.0],"velocity":[0.0,0.0,0.0],"plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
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
        "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery":[0,0,0,0]},
        "magazine": {"missiles": 0, "torpedoes": 0, "sand": 40},
        "loaded": loaded,
        "dodge_thrust":0,
        "assist_gunners":false,
        "can_jump":false,
        "sensor_locks": [],
        "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        }],
    "missiles":[],
    "actions":[],
    "planets":[
        {"name":"Planet1","position":[151_250_000_000.0,2_000_000.0,0.0],"velocity":[0.0,0.0,0.0],"color":"blue","radius":6_371_000.0,"mass":5.972e24,"visual_effects":[],
        "gravity_radius_1":6_374_591.720_121_858,"gravity_radius_05":9_015_034.065_187_568,"gravity_radius_025":12_749_183.440_243_715},
        {"name":"Planet2","position":[0.0,5_000_000.0,151_250_000_000.0],"velocity":[0.0,0.0,0.0],"color":"red","radius":30_000_000.0,"mass":3.00e23,"visual_effects":[]},
        {"name":"Planet3","position":[106_949_900_654.465_3,8000.0,106_949_900_654.465_3],"velocity":[0.0,0.0,0.0],"color":"green","radius":4_000_000.0,"mass":1e26,"visual_effects":[],
        "gravity_radius_2":18_444_949.772_822_74,"gravity_radius_1":26_085_098.126_016_46,"gravity_radius_05":36_889_899.545_645_48,"gravity_radius_025":52_170_196.252_032_92}
     ]});

    assert_json_eq!(sent_state(&entities), &cmp);

    Ok(())
  }
  #[tokio::test]
  async fn test_unordered_scenario_file() {
    let _ = pretty_env_logger::try_init();
    config_test_ship_templates().await;

    let entities = Entities::load_from_file("./tests/scenarios/test-scenario.json").await.unwrap();
    entities.check_references().expect("Scenario file failed validation");
  }

  #[test_log::test(tokio::test)]
  async fn test_load_from_file_uses_provided_ship_template_snapshot() {
    // Held for the whole test: it installs its own global registry and asserts
    // on it further down, so no other test may re-seed SHIP_TEMPLATES in the
    // meantime. Declared before the restore guard so the guard runs first.
    let templates_lock = lock_ship_templates_for_test().await;
    config_test_ship_templates_locked(&templates_lock).await;

    let previous_templates = get_ship_templates_snapshot();
    let _restore_guard = ShipTemplateRestoreGuard(previous_templates.as_ref().clone());

    let design_name = "Scenario Snapshot Test".to_string();
    let original_template = Arc::new(ShipDesignTemplate {
      name: design_name.clone(),
      displacement: 100,
      hull: 10,
      armor: 2,
      maneuver: 1,
      jump: 1,
      power: 25,
      fuel: 10,
      crew: 4,
      sensors: crate::ship::Sensors::Basic,
      stealth: None,
      countermeasures: None,
      computer: 1,
      streamlined: false,
      crew_skills: None,
      weapons: vec![],
      screens: vec![],
      features: vec![],
      magazine: crate::ship::Magazine::default(),
      software: vec![],
      computer_bis: false,
      computer_fib: false,
      radiation_shielding: false,
      drive_energy_efficient: 0,
      armoured_bulkheads: vec![],
      screen_energy_efficient: std::collections::BTreeMap::new(),
      hull_configuration: None,
      frozen_watch: 0,
      tl: 10,
      role: None,
      source: None,
      cost_mcr: None,
    });

    let mut scenario_templates = previous_templates.as_ref().clone();
    scenario_templates.insert(design_name.clone(), original_template);
    let scenario_templates = Arc::new(scenario_templates);

    let mut reloaded_templates = previous_templates.as_ref().clone();
    let mut updated_template = (*scenario_templates.get(&design_name).unwrap()).as_ref().clone();
    updated_template.power = 99;
    reloaded_templates.insert(design_name.clone(), Arc::new(updated_template));
    replace_ship_templates(reloaded_templates);

    let scenario_path = std::env::temp_dir().join(format!(
      "callisto_scenario_snapshot_{}_{}.json",
      std::process::id(),
      SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
    ));

    let scenario = json!({
      "metadata": {"name": "Snapshot test", "description": "Template snapshot test", "owner": "test-user"},
      "ships": [{
        "name": "Snapshot Test Ship",
        "position": [0.0, 0.0, 0.0],
        "velocity": [0.0, 0.0, 0.0],
        "plan": [[[0.0, 0.0, 0.0], 50000]],
        "design": design_name,
      }],
      "planets": [],
      "missiles": [],
      "actions": []
    });
    fs::write(&scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let entities = Entities::load_from_file_with_ship_templates(scenario_path.to_str().unwrap(), scenario_templates)
      .await
      .unwrap();

    let _ = fs::remove_file(&scenario_path);

    let ship = entities.ships.get("Snapshot Test Ship").unwrap();
    assert_eq!(ship.design.power, 25);
    assert_eq!(get_ship_template("Scenario Snapshot Test").unwrap().power, 99);
  }

  #[test_log::test(tokio::test)]
  async fn test_entities_equality() -> Result<(), String> {
    config_test_ship_templates().await;

    let mut entities1 = Entities::new();
    let mut entities2 = Entities::new();
    let design = Arc::new(ShipDesignTemplate::default());

    // Add some ships
    entities1.add_ship(
      "Ship1".to_string(),
      Vec3::new(1.0, 2.0, 3.0),
      Vec3::new(0.1, 0.2, 0.3),
      &design,
      None,
      None,
    );
    entities2.add_ship(
      "Ship1".to_string(),
      Vec3::new(1.0, 2.0, 3.0),
      Vec3::new(0.1, 0.2, 0.3),
      &design,
      None,
      None,
    );

    // Add some planets
    entities1.add_planet(
      "Planet1".to_string(),
      Vec3::new(7.0, 8.0, 9.0),
      "green".to_string(),
      None,
      6371e3,
      5.97e24,
      vec![],
    )?;
    entities2.add_planet(
      "Planet1".to_string(),
      Vec3::new(7.0, 8.0, 9.0),
      "green".to_string(),
      None,
      6371e3,
      5.97e24,
      vec![],
    )?;

    // Test equality
    assert_eq!(entities1, entities2, "Entities should be equal");

    // Modify one entity and test inequality
    entities2.ships.get_mut("Ship1").unwrap().set_position(Vec3::new(1.1, 2.1, 3.1));
    assert_ne!(entities1, entities2, "Entities should not be equal after modifying a ship");

    // Reset entities2
    entities2.ships.get_mut("Ship1").unwrap().set_position(Vec3::new(1.0, 2.0, 3.0));

    // Add an extra entity to entities1
    entities1.add_ship(
      "Ship2".to_string(),
      Vec3::new(10.0, 11.0, 12.0),
      Vec3::new(1.0, 1.1, 1.2),
      &design,
      None,
      None,
    );
    assert_ne!(
      entities1, entities2,
      "Entities should not be equal with different number of ships"
    );

    // Add the same extra entity to entities2
    entities2.add_ship(
      "Ship2".to_string(),
      Vec3::new(10.0, 11.0, 12.0),
      Vec3::new(1.0, 1.1, 1.2),
      &design,
      None,
      None,
    );
    assert_eq!(entities1, entities2, "Entities should be equal again");

    // Add some missiles to test
    entities1.launch_missile("Ship1", "Ship2", test_missile_weapon(), 1).unwrap();

    // Test the two should not be equal
    assert_ne!(
      entities1, entities2,
      "Entities should not be equal with different number of missiles"
    );

    // Add the same missile to entities2
    entities2.launch_missile("Ship1", "Ship2", test_missile_weapon(), 1).unwrap();
    assert_eq!(entities1, entities2, "Entities should be equal again");

    // Test with a different missile
    entities1.launch_missile("Ship1", "Ship2", test_missile_weapon(), 1).unwrap();
    assert_ne!(entities1, entities2, "Entities should not be equal with different missiles");

    // Add the same missile to entities2
    entities2.launch_missile("Ship1", "Ship2", test_missile_weapon(), 1).unwrap();
    assert_eq!(entities1, entities2, "Entities should be equal again");

    // Test with floating-point precision issues
    let mut entities3 = entities1.clone();
    entities3
      .planets
      .get_mut("Planet1")
      .unwrap()
      .set_position(Vec3::new(7.0 + 1e-32, 8.0, 9.0));
    assert_eq!(entities1, entities3, "Entities should be equal within floating-point precision");

    // Test with a significant change
    entities3
      .planets
      .get_mut("Planet1")
      .unwrap()
      .set_position(Vec3::new(7.0 + 1e-6, 8.0, 9.0));
    assert_ne!(
      entities1, entities3,
      "Entities should not be equal with significant position change"
    );

    // Test with velocity change.  This is kind of extreme as its on a missile and this should never happen in real code.980p[]'
    let mut entities4 = entities1.clone();
    entities4
      .missiles
      .get_mut("Ship1::Ship2::0")
      .unwrap()
      .set_velocity(Vec3::new(0.41, 0.51, 0.61));
    assert_ne!(entities1, entities4, "Entities should not be equal after velocity change");

    Ok(())
  }

  #[test_log::test]
  fn test_entities_len_and_is_empty() -> Result<(), String> {
    let mut entities = Entities::new();

    // Test empty entities
    assert_eq!(entities.len(), 0);
    assert!(entities.is_empty());

    // Add a ship
    entities.add_ship(
      String::from("Ship1"),
      Vec3::new(1.0, 2.0, 3.0),
      Vec3::zero(),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );

    // Test entities with one ship
    assert_eq!(entities.len(), 1);
    assert!(!entities.is_empty());

    // Add a planet
    entities.add_planet(
      String::from("Planet1"),
      Vec3::new(4.0, 5.0, 6.0),
      String::from("blue"),
      None,
      6371e3,
      5.97e24,
      vec![],
    )?;

    // Test entities with one ship and one planet
    assert_eq!(entities.len(), 2);
    assert!(!entities.is_empty());

    // Test with an empty entities
    entities = Entities::new();
    assert_eq!(entities.len(), 0);
    assert!(entities.is_empty());

    Ok(())
  }
  #[test_log::test]
  fn test_launch_missile_invalid_target() {
    let mut entities = Entities::new();
    let design = Arc::new(ShipDesignTemplate::default());

    entities.add_ship(
      String::from("Ship1"),
      Vec3::new(1.0, 2.0, 3.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );

    // Test launching a missile with an invalid target
    assert!(
      entities.launch_missile("Ship1", "Ship2", test_missile_weapon(), 1).is_err(),
      "Launching a missile with an invalid target should be an error"
    );

    // Test launching a missile with an invalid source
    assert!(
      entities.launch_missile("Ship2", "Ship1", test_missile_weapon(), 1).is_err(),
      "Launching a missile with an invalid source should be an error"
    );
  }

  #[test_log::test(tokio::test)]
  async fn test_check_references() {
    config_test_ship_templates().await;

    // The best way to test this to to build a scenario file and then
    // deserialize it into an Entities struct.
    // Then we run check_references on it.
    // Then we do the same thing but with an invalid scenario file.
    // Then we run check_references on it and it should fail.

    // Test 1: Valid file
    let scenario = json!({"ships":[
            {"name":"ship1","position":[1_000_000.0,0.0,0.0],"velocity":[1000.0,0.0,0.0],
             "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
             "hull":6,"structure":6},
            {"name":"ship2","position":[5000.0,0.0,5000.0],"velocity":[0.0,0.0,0.0],
             "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
             "hull":4, "structure":6}],
             "missiles":[{"name":"ship1::ship2::0","source":"ship1","target":"ship2","position":[0.0,0.0,500_000.0],"velocity":[0.0,0.0,0.0],"acceleration":[0.0,0.0,58.0],"burns":2}],
             "planets":[{"name":"sun","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"color":"yellow","radius":6.96e8,"mass":1.989e30},
                        {"name":"earth","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"color":"blue","radius":6.371e6,"mass":5.972e24,"primary":"sun"}]});

    let entities = serde_json::from_value::<Entities>(scenario).unwrap();
    assert!(
      entities.check_references().is_ok(),
      "A planet or missile names something that is not there"
    );

    // Test 2: Add missile with a non-existent target
    let bad_scenario = json!({"ships":[
            {"name":"ship1","position":[1_000_000.0,0.0,0.0],"velocity":[1000.0,0.0,0.0],
             "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
             "hull":6,"structure":6},
            {"name":"ship2","position":[5000.0,0.0,5000.0],"velocity":[0.0,0.0,0.0],
             "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
             "hull":4, "structure":6}],
             "missiles":[{"name":"ship1::ship2::0","source":"ship1","target":"ship2","position":[0.0,0.0,500_000.0],"velocity":[0.0,0.0,0.0],"acceleration":[0.0,0.0,58.0],"burns":2},
             {"name":"Invalid::1","source":"ship1","target":"InvalidShip","position":[0.0,0.0,500_000.0],"velocity":[0.0,0.0,0.0],"acceleration":[0.0,0.0,58.0],"burns":2}],
             "planets":[{"name":"sun","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"color":"yellow","radius":6.96e8,"mass":1.989e30},
                        {"name":"earth","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"color":"blue","radius":6.371e6,"mass":5.972e24,"primary":"sun"}]});

    let entities = serde_json::from_value::<Entities>(bad_scenario).unwrap();
    assert!(
      entities.check_references().is_err(),
      "Scenario file with bad missile should fail check_references"
    );

    // Test3: Add a planet with a non-existent primary
    let bad_scenario = json!({"ships":[
            {"name":"ship1","position":[1_000_000.0,0.0,0.0],"velocity":[1000.0,0.0,0.0],
             "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
             "hull":6,"structure":6},
            {"name":"ship2","position":[5000.0,0.0,5000.0],"velocity":[0.0,0.0,0.0],
             "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
             "hull":4, "structure":6}],
             "missiles":[{"name":"ship1::ship2::0","source":"ship1","target":"ship2","position":[0.0,0.0,500_000.0],"velocity":[0.0,0.0,0.0],"acceleration":[0.0,0.0,58.0],"burns":2}],
             "planets":[{"name":"sun","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"color":"yellow","radius":6.96e8,"mass":1.989e30},
                        {"name":"earth","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"color":"blue","radius":6.371e6,"mass":5.972e24,"primary":"InvalidPlanet"}]});

    let entities = serde_json::from_value::<Entities>(bad_scenario).unwrap();
    assert!(
      entities.check_references().is_err(),
      "Scenario file with bad planet should fail check_references"
    );
  }
  #[test_log::test]
  fn test_set_flight_plan() {
    let mut entities = Entities::new();

    // Add a ship
    entities.add_ship(
      String::from("TestShip"),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::zero(),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );

    // Create a flight plan
    let acceleration = Vec3::new(1.0, 2.0, 2.0);
    let duration = 5000;
    let plan = FlightPlan::new((acceleration, duration).into(), None);

    // Set the flight plan
    let result = entities.set_flight_plan("TestShip", &plan);

    // Assert that the flight plan was set successfully
    assert!(result.is_ok(), "Flight plan should be set successfully");

    // Verify that the flight plan was set correctly
    if let Some(ship) = entities.ships.get("TestShip") {
      let ship_plan = &ship.plan;
      assert_eq!(ship_plan.first().0, acceleration, "Acceleration should match");
      assert_eq!(ship_plan.first().1, duration, "Duration should match");
      assert!(ship_plan.second().is_none(), "Second acceleration should be None");
    } else {
      panic!("TestShip not found in entities");
    }

    // Test setting flight plan for non-existent ship
    let result = entities.set_flight_plan("NonExistentShip", &plan);
    assert!(result.is_err(), "Setting flight plan for non-existent ship should fail");
  }

  fn create_test_ship_sensors(name: &str, sensor_skill: u8) -> Ship {
    let mut crew = Crew::default();
    crew.set_skill(Skills::Sensors, sensor_skill);
    let mut ship = Ship::default();
    ship.set_crew(crew);
    ship.set_name(name.to_string());
    ship
  }

  fn create_test_missile(name: &str, target: &str) -> Missile {
    let mut missile = Missile::default();
    missile.set_name(name.to_string());
    missile.target = target.to_string();
    missile
  }

  #[test_log::test]
  fn test_jam_missiles() {
    let mut entities = Entities::default();
    let mut rng = StepRng::new(5, 0); // Will always roll 6 for predictable results

    // Create a ship with good sensor skills
    let ship = create_test_ship_sensors("defender", 4);
    entities.ships.insert("defender".to_string(), ship);

    let actions = vec![("defender".to_string(), vec![ShipAction::JamMissiles { operator: 0 }])];

    // Create missiles targeting the defender
    for i in 1..=8 {
      let missile = create_test_missile(&format!("missile{i}"), "defender");
      entities.missiles.insert(format!("missile{i}"), missile);
    }

    entities.check_references().unwrap();

    let boost_map = BoostMap::default();
    let effects = entities.sensor_actions(&actions, &boost_map, &mut rng);

    // With a roll of 6 and sensor skill of 4, check should be positive
    // resulting in successful jamming
    assert_eq!(entities.missiles.len(), 1); // Only one missile should be left
    assert_eq!(effects.len(), 15); // One message for jamming success and one for missile destruction
    assert!(effects.iter().any(|e| matches!(e,
        EffectMsg::Message { .. } if e.rendered().contains("destroyed by defender's jamming")
    )));

    let mut entities = Entities::default();
    let mut rng = StepRng::new(1, 0); // Will always roll 1 for predictable results
    let ship = create_test_ship_sensors("defender", 4);
    entities.ships.insert("defender".to_string(), ship);

    let actions = vec![("defender".to_string(), vec![ShipAction::JamMissiles { operator: 0 }])];

    // Create missiles targeting the defender
    let missile1 = create_test_missile("missile1", "defender");
    let missile2 = create_test_missile("missile2", "defender");
    entities.missiles.insert("missile1".to_string(), missile1);
    entities.missiles.insert("missile2".to_string(), missile2);

    entities.check_references().unwrap();

    let boost_map = BoostMap::default();
    let effects = entities.sensor_actions(&actions, &boost_map, &mut rng);

    // With a roll of 1 and sensor skill of 4, check should be negative
    // resulting in failed jamming
    assert_eq!(entities.missiles.len(), 2); // No missiles should be destroyed due to check result
    assert_eq!(effects.len(), 1); // Only one message for jamming failure
    assert!(effects.iter().any(|e| matches!(e,
        EffectMsg::Message { .. } if e.rendered().contains("defender jams inbound missiles") && e.rendered().contains("jamming failed")
    )));
  }

  /// A ship of 15,000 tons has two sensor stations on duty (High Guard
  /// p. 34): the sensop's action jams across everything inbound, and the
  /// second station jams the largest other salvo on its own, at the same
  /// skill. Never more stations than salvoes, and none under 15,000 tons.
  #[test_log::test]
  fn extra_sensor_stations_jam_the_largest_other_salvoes() {
    let big = |tons: u32, name: &str| {
      let design = Arc::new(ShipDesignTemplate {
        displacement: tons,
        ..ShipDesignTemplate::default()
      });
      let mut crew = Crew::default();
      crew.set_skill(Skills::Sensors, 4);
      let mut ship = Ship::new(name.to_string(), Vec3::zero(), Vec3::zero(), &design, Some(crew), None);
      ship.set_name(name.to_string());
      ship
    };
    let salvo = |name: &str, target: &str, count: u16| {
      let mut missile = create_test_missile(name, target);
      missile.count = count;
      missile
    };
    let run = |tons: u32, counts: &[u16]| -> (Vec<String>, Vec<u16>) {
      let mut entities = Entities::default();
      let mut rng = StepRng::new(5, 0); // Always a 6: every check made is made.
      entities.ships.insert("defender".to_string(), big(tons, "defender"));
      for (i, count) in counts.iter().enumerate() {
        let name = format!("salvo{i}");
        entities.missiles.insert(name.clone(), salvo(&name, "defender", *count));
      }
      entities.check_references().unwrap();
      let actions = vec![("defender".to_string(), vec![ShipAction::JamMissiles { operator: 0 }])];
      let effects = entities.sensor_actions(&actions, &BoostMap::default(), &mut rng);
      let lines: Vec<String> = effects.iter().map(EffectMsg::rendered).collect();
      let mut left: Vec<u16> = entities.missiles.values().map(|m| m.count).collect();
      left.sort_unstable();
      (lines, left)
    };
    let station_lines = |lines: &[String]| lines.iter().filter(|l| l.contains("from sensor station")).count();

    // Two stations, three salvoes: the sensop's jam and one more, on the
    // largest salvo left.
    let (lines, left) = run(15_000, &[40, 30, 2]);
    assert_eq!(station_lines(&lines), 1, "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("from sensor station 2")), "{lines:?}");
    // Both jams destroyed something.
    assert!(left.iter().map(|c| u32::from(*c)).sum::<u32>() < 72, "{left:?}");

    // One salvo: nothing for the second station to do.
    let (lines, _) = run(15_000, &[40]);
    assert_eq!(station_lines(&lines), 0, "{lines:?}");

    // Ten stations, three salvoes: two extra jams, one to a salvo.
    let (lines, _) = run(75_000, &[40, 30, 20]);
    assert_eq!(station_lines(&lines), 2, "{lines:?}");
    // A salvo the sensop's jam finished off is not one to jam again.
    let (lines, _) = run(75_000, &[40, 30, 2]);
    assert_eq!(station_lines(&lines), 1, "{lines:?}");

    // Under 15,000 tons there is one station.
    let (lines, _) = run(14_999, &[40, 30, 2]);
    assert_eq!(station_lines(&lines), 0, "{lines:?}");
  }

  /// The captains' revives, as the round ends: the crew comes back from the
  /// berths, no more than were lost, and the log says so either way.
  #[test_log::test]
  fn the_frozen_watch_is_revived_as_the_round_ends() {
    let design = Arc::new(ShipDesignTemplate {
      displacement: 6_000,
      crew: 1_000,
      frozen_watch: 50,
      ..ShipDesignTemplate::default()
    });
    let mut entities = Entities::default();
    let mut ship = Ship::new("Big".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    ship.current_crew = 900;
    entities.ships.insert("Big".to_string(), ship);
    let ship = Ship::new("Whole".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.ships.insert("Whole".to_string(), ship);
    entities.check_references().unwrap();

    let effects = entities.revive_watch_pass(&[
      ("Big".to_string(), 30),
      ("Whole".to_string(), 10),
      ("Gone".to_string(), 5),
    ]);
    let lines: Vec<String> = effects.iter().map(EffectMsg::rendered).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
      lines[0].contains("Big revives 30 of the frozen watch: crew back to 93%, 20 left"),
      "{}",
      lines[0]
    );
    assert!(lines[1].contains("full strength"), "{}", lines[1]);
    let big = entities.ships.get("Big").unwrap();
    assert_eq!((big.current_crew, big.frozen_watch), (930, 20));
  }

  /// Same-round-impact jamming: when an attacker launches a missile at a
  /// nearby defender close enough that the missile would impact during the
  /// same round's `update_all`, the defender's `JamMissiles` action must
  /// still be able to destroy it. This is the bug fixed by moving the
  /// `JamMissiles` pass to after `fire_actions` in `Entities::play_round`. Here
  /// we exercise the same ordering directly on `Entities`: launch the
  /// missile, then run the jam pass, and confirm the just-launched missile
  /// is destroyed (and never had a chance to impact).
  #[test_log::test]
  fn test_jam_missiles_after_same_round_launch() {
    let mut entities = Entities::default();
    let mut rng = StepRng::new(5, 0); // Roll 6 → jamming succeeds with sensor 4

    // Attacker and a defender with strong sensors. No specific positioning
    // is required to exercise the bug at the Entities level — what matters
    // is that the missile is in `self.missiles` when `jam_missiles` runs,
    // which is exactly what happens once the jam pass moves after
    // `fire_actions`.
    entities
      .ships
      .insert("attacker".to_string(), create_test_ship_sensors("attacker", 0));
    entities
      .ships
      .insert("defender".to_string(), create_test_ship_sensors("defender", 4));

    // Mimic the post-fix round ordering: a launch (from fire_actions) followed
    // by a jam pass (the second sensor_actions call).
    entities
      .launch_missile("attacker", "defender", test_missile_weapon(), 1)
      .unwrap();
    assert_eq!(entities.missiles.len(), 1, "Missile should be in flight after launch");

    let actions = vec![("defender".to_string(), vec![ShipAction::JamMissiles { operator: 0 }])];
    let boost_map = BoostMap::default();
    let effects = entities.sensor_actions(&actions, &boost_map, &mut rng);

    assert_eq!(
      entities.missiles.len(),
      0,
      "Just-launched missile should be destroyed by post-fire jamming"
    );
    assert!(
      effects.iter().any(|e| matches!(e,
        EffectMsg::Message { .. } if e.rendered().contains("destroyed by defender's jamming")
      )),
      "Expected a 'destroyed by jamming' effect message"
    );
  }

  #[test_log::test]
  fn test_sensor_lock() {
    let mut entities = Entities::default();
    let mut rng = StepRng::new(1, 0); // Will always roll 2 for predictable results

    // Create two ships
    let ship1 = create_test_ship_sensors("attacker", 2);
    let ship2 = create_test_ship_sensors("target", 2);

    let actions = vec![(
      "attacker".to_string(),
      vec![ShipAction::SensorLock {
        target: "target".to_string(),
        operator: 0,
      }],
    )];
    entities.ships.insert("attacker".to_string(), ship1);
    entities.ships.insert("target".to_string(), ship2);
    // Inserting straight into the map bypasses add_ship, so seed the contacts a
    // loaded scenario would already have. Without them the action is refused
    // for want of a sensor contact rather than resolved.
    entities.establish_initial_contacts();

    let boost_map = BoostMap::default();
    let effects = entities.sensor_actions(&actions, &boost_map, &mut rng);
    assert!(effects.iter().any(|e| matches!(e,
        EffectMsg::Message { .. } if e.rendered().contains("attempts a sensor lock on target") && e.rendered().contains("no lock")
    )));
    let mut rng = StepRng::new(5, 0); // Will always roll 6 for predictable results

    let boost_map = BoostMap::default();
    let effects = entities.sensor_actions(&actions, &boost_map, &mut rng);

    // With a roll of 6 and sensor skill of 4, the lock should be established
    assert!(effects.iter().any(|e| matches!(e,
        EffectMsg::Message { .. } if e.rendered().contains("attempts a sensor lock on target") && e.rendered().contains("lock established")
    )));

    let attacker = entities.ships.get("attacker").unwrap();

    assert!(attacker.sensor_locks.contains(&"target".to_string()));
  }

  #[test]
  fn test_break_sensor_lock() {
    let mut entities = Entities::default();
    let mut rng = StepRng::new(6, 0);

    // Create two ships
    let ship1 = create_test_ship_sensors("defender", 4);
    let mut ship2 = create_test_ship_sensors("attacker", 2);

    // Set up initial sensor lock
    ship2.sensor_locks.push("defender".to_string());
    let actions = vec![(
      "defender".to_string(),
      vec![ShipAction::BreakSensorLock {
        target: "attacker".to_string(),
        operator: 0,
      }],
    )];

    entities.ships.insert("defender".to_string(), ship1);
    entities.ships.insert("attacker".to_string(), ship2.clone());

    let boost_map = BoostMap::default();
    let effects = entities.sensor_actions(&actions, &boost_map, &mut rng);

    // Check that the lock was broken
    assert!(effects.iter().any(|e| matches!(e,
        EffectMsg::Message { .. } if e.rendered().contains("broke")
    )));

    {
      let attacker = entities.ships.get("attacker").unwrap();
      assert!(
        attacker.sensor_locks.is_empty(),
        "the lock should have been broken: {:?}",
        attacker.sensor_locks
      );
    }

    let mut rng = StepRng::new(1, 1); // Increment rolls to have attacker win (they roll second)
    entities
      .ships
      .get_mut("attacker")
      .unwrap()
      .sensor_locks
      .push("defender".to_string());
    let boost_map = BoostMap::default();
    let effects = entities.sensor_actions(&actions, &boost_map, &mut rng);

    // Check that the lock was not broken
    assert!(effects.iter().any(|e| matches!(e,
        EffectMsg::Message { .. } if e.rendered().contains("breaks the sensor lock held by") && e.rendered().contains("lock holds")
    )));
  }

  #[test]
  fn test_jam_comms() {
    let mut entities = Entities::default();
    let mut rng = StepRng::new(0, 0); // Will always roll 1 for predictable results

    // Create two ships
    let ship1 = create_test_ship_sensors("jammer", 2);
    let ship2 = create_test_ship_sensors("target", 3);

    let actions = vec![(
      "jammer".to_string(),
      vec![ShipAction::JamComms {
        target: "target".to_string(),
        operator: 0,
      }],
    )];

    entities.ships.insert("jammer".to_string(), ship1);
    entities.ships.insert("target".to_string(), ship2);
    // Bypassing add_ship means no contacts; seed them as a scenario load would.
    entities.establish_initial_contacts();

    let boost_map = BoostMap::default();
    let effects = entities.sensor_actions(&actions, &boost_map, &mut rng);

    assert!(effects.iter().any(|e| matches!(e,
        EffectMsg::Message { .. } if e.rendered().contains("jams comms on") && e.rendered().contains("jamming failed")
    )));

    let mut rng = StepRng::new(4, 1); // Going past 6 on second two rolls ensures jammer wins
    let boost_map = BoostMap::default();
    let effects = entities.sensor_actions(&actions, &boost_map, &mut rng);
    // With high sensor skill and good roll, jamming should succeed
    assert!(effects.iter().any(|e| matches!(e,
        EffectMsg::Message { .. } if e.rendered().contains("jams comms on") && e.rendered().contains("comms jammed")
    )));
  }

  async fn setup_sensor_test_ships(
    attack_name: &str, attack_crew_skill: u8, target_name: &str, target_crew_skill: u8, attack_design: &str,
    target_design: &str,
  ) -> Entities {
    // Load ship templates
    let templates = crate::ship::load_ship_templates_from_dir(crate::ship::DEFAULT_SHIP_TEMPLATES_DIR)
      .await
      .expect("Unable to load ship templates directory.");

    // Create entities
    let mut entities = Entities::new();

    for (name, design, skill) in [
      (attack_name, attack_design, attack_crew_skill),
      (target_name, target_design, target_crew_skill),
    ] {
      let mut crew = Crew::default();
      crew.set_skill(Skills::Sensors, skill);
      let design = templates.get(design).unwrap();
      entities.add_ship(name.to_string(), Vec3::zero(), Vec3::zero(), design, Some(crew), None);
    }

    entities
  }

  /// Build two ships a fixed distance apart, with an optional stealth grade on
  /// the second, for the detection-pass tests below.
  fn detection_pair(stealth: Option<crate::ship::Stealth>, separation: f64) -> Entities {
    let mut entities = Entities::default();
    let plain = Arc::new(ShipDesignTemplate::default());
    let hidden = Arc::new(ShipDesignTemplate {
      stealth,
      ..ShipDesignTemplate::default()
    });
    entities.add_ship("Seeker".to_string(), Vec3::zero(), Vec3::zero(), &plain, None, None);
    entities.add_ship(
      "Quarry".to_string(),
      Vec3::new(separation, 0.0, 0.0),
      Vec3::zero(),
      &hidden,
      None,
      None,
    );
    // Scenarios no longer open with contacts; these tests are about what
    // happens once there is one, so seed explicitly.
    entities.establish_initial_contacts();
    entities
  }

  fn holds_contact(entities: &Entities, observer: &str, target: &str) -> bool {
    entities.ships.get(observer).unwrap().contacts.iter().any(|name| name == target)
  }

  /// A stealthed hull is not handed to the enemy at scenario load; an ordinary
  /// one is, because it would be found within a round or two regardless.
  #[test]
  fn stealthed_ships_start_undetected() {
    let entities = detection_pair(Some(crate::ship::Stealth::Advanced), 10_000.0);
    assert!(!holds_contact(&entities, "Seeker", "Quarry"), "stealth should start hidden");
    assert!(
      holds_contact(&entities, "Quarry", "Seeker"),
      "the plain hull should still be visible to the stealth ship"
    );

    let entities = detection_pair(None, 10_000.0);
    assert!(
      holds_contact(&entities, "Seeker", "Quarry"),
      "an ordinary hull should start detected"
    );
  }

  /// A scenario that opens with ships beyond Distant opens with them unaware
  /// of each other: past 50,000 km everything is an undifferentiated blip, so
  /// there is nothing to seed.
  #[test]
  fn ships_beyond_distant_are_not_seeded() {
    let entities = detection_pair(None, 6.0e7);
    assert!(
      !holds_contact(&entities, "Seeker", "Quarry"),
      "nothing should be in contact across more than Distant"
    );
    assert!(!holds_contact(&entities, "Quarry", "Seeker"));

    // Just inside the edge, they are.
    let entities = detection_pair(None, 4.9e7);
    assert!(holds_contact(&entities, "Seeker", "Quarry"), "inside Distant is seeded");
  }

  /// Acquisition needs active sensors: "attempting to locate a ship with this
  /// level of accuracy requires the use of active sensors" (High Guard p. 77).
  #[test]
  fn a_dark_ship_acquires_nothing() {
    let mut entities = detection_pair(Some(crate::ship::Stealth::Basic), 10_000.0);
    entities.ships.get_mut("Seeker").unwrap().set_emissions(Some(false), None);
    let snapshot = entities.ship_deep_copy();
    let mut rng = SmallRng::seed_from_u64(4);

    for _ in 0..30 {
      entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);
    }

    assert!(
      !holds_contact(&entities, "Seeker", "Quarry"),
      "a ship running dark should never acquire a contact, however long it looks"
    );
  }

  /// With sensors up, a merely Basic-stealth hull is found before long.
  #[test]
  fn an_active_ship_eventually_finds_a_stealthed_one() {
    let mut entities = detection_pair(Some(crate::ship::Stealth::Basic), 10_000.0);
    let snapshot = entities.ship_deep_copy();
    let mut rng = SmallRng::seed_from_u64(4);

    let mut found = false;
    for _ in 0..30 {
      entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);
      if holds_contact(&entities, "Seeker", "Quarry") {
        found = true;
        break;
      }
    }
    assert!(found, "30 rounds should be more than enough to find a Basic-stealth hull");
  }

  /// Build a picket with a contact nobody else has, plus a quiet team-mate.
  /// `blue` ships on Blue and `red` on Red, named `Blue 1`, `Red 1` and so on.
  fn two_fleets(blue: usize, red: usize) -> Entities {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    for (team, count) in [(Team::Blue, blue), (Team::Red, red)] {
      for i in 1..=count {
        let name = format!("{team:?} {i}");
        entities.add_ship(name.clone(), Vec3::zero(), Vec3::zero(), &design, None, None);
        entities.ships.get_mut(&name).unwrap().team = Some(team);
      }
    }
    entities
  }

  fn squadron_of(entities: &Entities, ship: &str) -> Option<String> {
    entities.ships.get(ship).unwrap().squadron.clone()
  }

  fn names(prefix: &str, range: std::ops::RangeInclusive<usize>) -> Vec<String> {
    range.map(|i| format!("{prefix} {i}")).collect()
  }

  #[test]
  fn ships_join_and_leave_a_squadron() {
    let mut entities = two_fleets(3, 0);
    entities.set_squadron(&names("Blue", 1..=2), Some("  Lance ")).unwrap();
    assert_eq!(squadron_of(&entities, "Blue 1").as_deref(), Some("Lance"));
    assert_eq!(squadron_of(&entities, "Blue 3"), None);
    entities.set_squadron(&names("Blue", 1..=1), None).unwrap();
    assert_eq!(squadron_of(&entities, "Blue 1"), None);
    assert_eq!(squadron_of(&entities, "Blue 2").as_deref(), Some("Lance"));
  }

  #[test]
  fn a_squadron_holds_at_most_twenty() {
    let mut entities = two_fleets(22, 0);
    entities.set_squadron(&names("Blue", 1..=20), Some("Lance")).unwrap();
    let err = entities.set_squadron(&names("Blue", 21..=21), Some("Lance")).unwrap_err();
    assert!(err.contains("at most 20"), "{err}");
    assert_eq!(squadron_of(&entities, "Blue 21"), None);
    // Moving ships already in it does not count them twice.
    entities.set_squadron(&names("Blue", 1..=20), Some("Lance")).unwrap();
  }

  #[test]
  fn a_squadron_is_within_one_team() {
    let mut entities = two_fleets(1, 1);
    let both = vec!["Blue 1".to_string(), "Red 1".to_string()];
    assert!(entities.set_squadron(&both, Some("Mixed")).is_err());
    assert_eq!(squadron_of(&entities, "Blue 1"), None);
    // Each team may have a squadron of the same name, and they are separate.
    entities.set_squadron(&both[..1], Some("Alpha")).unwrap();
    entities.set_squadron(&both[1..], Some("Alpha")).unwrap();
    entities.rename_squadron(Some(Team::Blue), "Alpha", "Beta").unwrap();
    assert_eq!(squadron_of(&entities, "Blue 1").as_deref(), Some("Beta"));
    assert_eq!(squadron_of(&entities, "Red 1").as_deref(), Some("Alpha"));
  }

  #[test]
  fn squadron_names_and_renames_are_checked() {
    let mut entities = two_fleets(2, 0);
    assert!(entities.set_squadron(&names("Blue", 1..=1), Some("   ")).is_err());
    assert!(entities.set_squadron(&names("Blue", 1..=1), Some(&"x".repeat(41))).is_err());
    assert!(entities.set_squadron(&names("Blue", 1..=1), Some("Nobody")).is_ok());
    assert!(entities.set_squadron(&["Ghost".to_string()], Some("Lance")).is_err());
    entities.set_squadron(&names("Blue", 2..=2), Some("Lance")).unwrap();
    assert!(entities.rename_squadron(Some(Team::Blue), "Lance", "Nobody").is_err());
    assert!(entities.rename_squadron(Some(Team::Blue), "Missing", "Other").is_err());
    entities.rename_squadron(Some(Team::Blue), "Lance", "Spear").unwrap();
    assert_eq!(squadron_of(&entities, "Blue 2").as_deref(), Some("Spear"));
  }

  fn orders_on(entities: &Entities, ship: &str) -> (Option<String>, Option<String>, Option<String>) {
    let ship = entities.ships.get(ship).unwrap();
    (ship.fleet_orders.clone(), ship.squadron_orders.clone(), ship.orders.clone())
  }

  #[test]
  fn orders_go_to_their_scope() {
    let mut entities = two_fleets(3, 1);
    entities.set_squadron(&names("Blue", 1..=2), Some("Lance")).unwrap();
    entities
      .set_orders("Blue 3", OrdersScope::Fleet, Some("Hold the gate."))
      .unwrap();
    entities
      .set_orders("Blue 1", OrdersScope::Squadron, Some(" Fighters first. "))
      .unwrap();
    entities
      .set_orders("Blue 2", OrdersScope::Ship, Some("Stay by the flagship."))
      .unwrap();
    let fleet = Some("Hold the gate.".to_string());
    let lance = Some("Fighters first.".to_string());
    assert_eq!(orders_on(&entities, "Blue 1"), (fleet.clone(), lance.clone(), None));
    assert_eq!(
      orders_on(&entities, "Blue 2"),
      (fleet.clone(), lance, Some("Stay by the flagship.".to_string()))
    );
    assert_eq!(orders_on(&entities, "Blue 3"), (fleet, None, None));
    assert_eq!(
      orders_on(&entities, "Red 1"),
      (None, None, None),
      "another team's ships are untouched"
    );
    assert!(
      entities.set_orders("Blue 3", OrdersScope::Squadron, Some("x")).is_err(),
      "Blue 3 is in none"
    );
    entities.set_orders("Blue 3", OrdersScope::Fleet, Some("  ")).unwrap();
    assert_eq!(orders_on(&entities, "Blue 1").0, None, "blank clears");
  }

  #[test]
  fn the_newest_order_replaces_the_narrower_ones_under_it() {
    let mut entities = two_fleets(3, 1);
    entities.set_squadron(&names("Blue", 1..=2), Some("Lance")).unwrap();
    entities
      .set_orders("Blue 1", OrdersScope::Squadron, Some("Fighters first."))
      .unwrap();
    entities
      .set_orders("Blue 2", OrdersScope::Ship, Some("Stay by the flagship."))
      .unwrap();
    entities.set_orders("Blue 3", OrdersScope::Ship, Some("Scout ahead.")).unwrap();
    entities.set_orders("Red 1", OrdersScope::Ship, Some("Run.")).unwrap();

    // A squadron's order replaces her ships' own, and only theirs.
    entities
      .set_orders("Blue 1", OrdersScope::Squadron, Some("Screen the line."))
      .unwrap();
    assert_eq!(orders_on(&entities, "Blue 2").2, None);
    assert_eq!(orders_on(&entities, "Blue 3").2.as_deref(), Some("Scout ahead."));

    // The fleet's replaces every squadron's and ship's on the team.
    entities.set_orders("Blue 3", OrdersScope::Fleet, Some("Engage.")).unwrap();
    let engage = Some("Engage.".to_string());
    for ship in ["Blue 1", "Blue 2", "Blue 3"] {
      assert_eq!(orders_on(&entities, ship), (engage.clone(), None, None), "{ship}");
    }
    assert_eq!(
      orders_on(&entities, "Red 1").2.as_deref(),
      Some("Run."),
      "another team's are untouched"
    );

    // A narrower order given after it stands beside it; withdrawing the
    // fleet's leaves it alone.
    entities
      .set_orders("Blue 1", OrdersScope::Squadron, Some("Wing 1, screen the flagship."))
      .unwrap();
    entities.set_orders("Blue 3", OrdersScope::Fleet, None).unwrap();
    assert_eq!(
      orders_on(&entities, "Blue 1").1.as_deref(),
      Some("Wing 1, screen the flagship.")
    );
  }

  #[test]
  fn a_ship_takes_up_her_squadrons_orders_and_leaves_them_behind() {
    let mut entities = two_fleets(3, 0);
    entities.set_squadron(&names("Blue", 1..=1), Some("Lance")).unwrap();
    entities
      .set_orders("Blue 1", OrdersScope::Squadron, Some("Fighters first."))
      .unwrap();
    entities.set_squadron(&names("Blue", 2..=2), Some("Lance")).unwrap();
    assert_eq!(orders_on(&entities, "Blue 2").1.as_deref(), Some("Fighters first."));
    entities.set_squadron(&names("Blue", 2..=2), None).unwrap();
    assert_eq!(orders_on(&entities, "Blue 2").1, None);
  }

  fn handoff_pair(picket_team: Option<crate::ship::Team>, mate_team: Option<crate::ship::Team>) -> Entities {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    for (name, pos) in [("Picket", 0.0), ("Mate", 1.0e6), ("Bogey", 2.0e6)] {
      entities.add_ship(name.to_string(), Vec3::new(pos, 0.0, 0.0), Vec3::zero(), &design, None, None);
    }
    {
      let picket = entities.ships.get_mut("Picket").unwrap();
      picket.team = picket_team;
      picket.set_handoff_sensors(true);
    }
    // The picket has found everything; the quiet ship has found nothing, which
    // is what the hand-off is for.
    entities.establish_initial_contacts();
    {
      let mate = entities.ships.get_mut("Mate").unwrap();
      mate.team = mate_team;
      mate.contacts.clear();
    }
    entities
  }

  /// The point of the mechanic: a quiet ship inherits what the picket can see.
  #[test]
  fn handoff_shares_contacts_within_a_team() {
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    let effects = entities.sensor_handoff_pass();

    assert!(
      holds_contact(&entities, "Mate", "Bogey"),
      "the quiet ship should inherit the picket's contact"
    );
    assert!(
      effects
        .iter()
        .any(|e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains("receives contact on Bogey"))),
      "the hand-off should be reported"
    );
  }

  /// A hand-off refused for range says so. Silence left a crew watching a
  /// team-mate hold a contact that never arrived, with nothing to explain it.
  #[test]
  fn a_range_blocked_handoff_says_why() {
    // The contact sits beyond Distant from the recipient, though the picket
    // holds it and the link between the two ships is fine.
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    entities
      .ships
      .get_mut("Bogey")
      .unwrap()
      .set_position(Vec3::new(2.0e9, 0.0, 0.0));

    let effects = entities.sensor_handoff_pass();
    assert!(!holds_contact(&entities, "Mate", "Bogey"));
    assert!(
      effects.iter().any(
        |e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains("cannot be handed a contact on Bogey"))
      ),
      "the refusal should be reported: {effects:?}"
    );

    // And when it is the link itself that is too long.
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    entities.ships.get_mut("Mate").unwrap().set_position(Vec3::new(2.0e9, 0.0, 0.0));

    let effects = entities.sensor_handoff_pass();
    assert!(!holds_contact(&entities, "Mate", "Bogey"));
    assert!(
      effects
        .iter()
        .any(|e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains("beyond Distant from Picket"))),
      "the broken link should be reported: {effects:?}"
    );
  }

  /// A hand-off that could not happen this round happens the next one. The
  /// report was that it only ever worked on the round the contact was made.
  #[test]
  fn handoff_retries_in_later_rounds() {
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));

    // Round one: the recipient is jammed, so nothing reaches it.
    entities.ships.get_mut("Mate").unwrap().comms_jammed = true;
    entities.sensor_handoff_pass();
    assert!(!holds_contact(&entities, "Mate", "Bogey"), "jammed, so nothing this round");

    // Round two: the jamming has lapsed and the picket still holds the contact.
    entities.clear_comms_jamming();
    entities.sensor_handoff_pass();
    assert!(
      holds_contact(&entities, "Mate", "Bogey"),
      "the contact should be handed off in a later round too"
    );
  }

  /// Nothing is shared across sides, or with an unaligned ship.
  #[test]
  fn handoff_does_not_cross_teams() {
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Blue));
    entities.sensor_handoff_pass();
    assert!(!holds_contact(&entities, "Mate", "Bogey"), "the other side should get nothing");

    let mut entities = handoff_pair(Some(crate::ship::Team::Red), None);
    entities.sensor_handoff_pass();
    assert!(
      !holds_contact(&entities, "Mate", "Bogey"),
      "an unaligned ship should get nothing"
    );
  }

  /// Broad Spectrum EW jams for a ship whose operator did not, at no skill.
  #[test]
  fn broad_spectrum_jams_without_a_sensop() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Picket".to_string(),
      displacement: 400,
      computer: 20,
      sensors: crate::ship::Sensors::Advanced,
      software: vec![Software::new(SoftwareKind::BroadSpectrumEw, 0)],
      ..ShipDesignTemplate::default()
    });
    let mut entities = Entities::default();
    entities.add_ship("Picket".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.add_ship(
      "Raider".to_string(),
      Vec3::new(10000.0, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities
      .launch_missile(
        "Raider",
        "Picket",
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 1),
        1,
      )
      .unwrap();
    assert_eq!(entities.missiles.len(), 1);

    // Every die a 6, so the program's own check lands.
    let mut rng = StepRng::new(5, 0);
    let effects = entities.broad_spectrum_pass(&HashSet::new(), &mut rng);
    assert!(
      format!("{effects:?}").contains("broad spectrum"),
      "the program should say it acted: {effects:?}"
    );
    assert_eq!(entities.missiles.len(), 0, "and the salvo should be jammed");
  }

  /// "Each salvo can still only be subjected to one electronic warfare
  /// action", so an operator who already jammed leaves nothing for it.
  #[test]
  fn broad_spectrum_stands_aside_for_the_sensop() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Picket".to_string(),
      displacement: 400,
      computer: 20,
      software: vec![Software::new(SoftwareKind::BroadSpectrumEw, 0)],
      ..ShipDesignTemplate::default()
    });
    let mut entities = Entities::default();
    entities.add_ship("Picket".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.add_ship(
      "Raider".to_string(),
      Vec3::new(10000.0, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities
      .launch_missile(
        "Raider",
        "Picket",
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 1),
        1,
      )
      .unwrap();

    let mut rng = StepRng::new(5, 0);
    let already: HashSet<String> = std::iter::once("Picket".to_string()).collect();
    let effects = entities.broad_spectrum_pass(&already, &mut rng);
    assert!(effects.is_empty(), "nothing to add: {effects:?}");
    assert_eq!(entities.missiles.len(), 1);
  }

  /// Auto-Repair is a pool: each point is either an attempt the computer
  /// makes itself through the drones, or a DM on someone else's. A ship with
  /// no engineer left can still put itself back together, slowly.
  #[test]
  fn the_computer_repairs_on_its_own_through_the_drones() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Tender".to_string(),
      displacement: 400,
      power: 500,
      computer: 20,
      software: vec![Software::new(SoftwareKind::AutoRepair, 2)],
      features: vec![crate::ship::ShipFeature {
        name: "Repair drones".to_string(),
        power: 0,
        default_on: false,
        kind: Some(crate::ship::FeatureKind::RepairDrones),
      }],
      ..ShipDesignTemplate::default()
    });
    let mut entities = Entities::default();
    entities.add_ship("Magenta".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    {
      let ship = entities.ships.get_mut("Magenta").unwrap();
      ship.crit_level[ShipSystem::Sensors as usize] = 1;
      assert_eq!(ship.auto_repair_mod(), 2, "two points a round");
      // Somebody aboard who can actually fly them, which the drones hold to
      // their own rating of 1.
      let mut crew = ship.get_crew().clone();
      let mut engineer = crew.engineer_at(0);
      engineer.remote_ops = 2;
      crew.set_engineer(0, engineer);
      ship.set_crew(crew);
    }

    // Every die a 6, so the attempt lands: the point is that it happens at
    // all, without an engineer spending their order.
    let mut rng = StepRng::new(u64::MAX, 0);
    let effects = entities.engineer_actions(
      &[(
        "Magenta".to_string(),
        vec![ShipAction::ComputerRepair {
          system: ShipSystem::Sensors,
        }],
      )],
      &BoostMap::default(),
      &mut rng,
    );
    assert_eq!(
      entities.ships.get("Magenta").unwrap().crit_level[ShipSystem::Sensors as usize],
      0,
      "{effects:?}"
    );
    assert!(format!("{effects:?}").contains("repair drones"), "{effects:?}");
  }

  /// The drones are flown by whoever has Electronics (remote ops), held to
  /// the drones' own rating of 1. A crew that says nothing about it is rated
  /// 0, as it is at every other engineering skill.
  #[test]
  fn drone_repairs_roll_on_remote_ops() {
    let drones = crate::ship::ShipFeature {
      name: "Repair drones".to_string(),
      power: 0,
      default_on: false,
      kind: Some(crate::ship::FeatureKind::RepairDrones),
    };
    let design = Arc::new(ShipDesignTemplate {
      name: "Tender".to_string(),
      displacement: 400,
      computer: 20,
      software: vec![Software::new(SoftwareKind::AutoRepair, 1)],
      features: vec![drones],
      ..ShipDesignTemplate::default()
    });
    let mut entities = Entities::default();
    entities.add_ship("Magenta".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    assert_eq!(entities.drone_repair_dm("Magenta"), 0, "a crew that says nothing is rated 0");

    // Someone who actually knows the job is still held to the drones.
    {
      let ship = entities.ships.get_mut("Magenta").unwrap();
      let mut crew = ship.get_crew().clone();
      let mut engineer = crew.engineer_at(0);
      engineer.remote_ops = 3;
      crew.set_engineer(0, engineer);
      ship.set_crew(crew);
    }
    assert_eq!(
      entities.drone_repair_dm("Magenta"),
      1,
      "the drones are rated 1, whoever flies them"
    );
  }

  /// No drones, no attempts: the program has nothing to send out.
  #[test]
  fn auto_repair_without_drones_does_nothing() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Unfitted".to_string(),
      displacement: 400,
      computer: 20,
      software: vec![Software::new(SoftwareKind::AutoRepair, 2)],
      ..ShipDesignTemplate::default()
    });
    let mut entities = Entities::default();
    entities.add_ship("Bare".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.ships.get_mut("Bare").unwrap().crit_level[ShipSystem::Sensors as usize] = 1;

    let mut rng = StepRng::new(u64::MAX, 0);
    let effects = entities.engineer_actions(
      &[(
        "Bare".to_string(),
        vec![ShipAction::ComputerRepair {
          system: ShipSystem::Sensors,
        }],
      )],
      &BoostMap::default(),
      &mut rng,
    );
    assert_eq!(
      entities.ships.get("Bare").unwrap().crit_level[ShipSystem::Sensors as usize],
      1,
      "nothing should have been repaired"
    );
    assert!(format!("{effects:?}").contains("no Auto-Repair capacity"), "{effects:?}");
  }

  /// A host feeds as many ships as it has spare Bandwidth points, and
  /// software it is running eats into that: "the ship is using 10 Bandwidth
  /// to run an Evade/1 program, leaving it with five points of available
  /// Bandwidth. Therefore, the ship can hand-off its sensor data to a maximum
  /// of five other ships" (High Guard p. 78).
  #[test]
  fn running_software_eats_the_bandwidth_a_handoff_needs() {
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    {
      let picket = entities.ships.get_mut("Picket").unwrap();
      picket.current_computer = 10;
      picket.software = vec![Software::new(SoftwareKind::Evade, 1)];
      picket.software_running = vec![Software::new(SoftwareKind::Evade, 1)];
      assert_eq!(picket.bandwidth_spare(), 0, "Evade/1 fills a Computer/10");
    }
    let effects = entities.sensor_handoff_pass();
    assert!(
      !holds_contact(&entities, "Mate", "Bogey"),
      "a host with nothing spare cannot share"
    );
    assert!(
      format!("{effects:?}").contains("no computer Bandwidth available"),
      "{effects:?}"
    );

    // Shut the program down and the link is there again.
    entities
      .ships
      .get_mut("Picket")
      .unwrap()
      .set_software_running(Software::new(SoftwareKind::Evade, 1), false);
    entities.sensor_handoff_pass();
    assert!(holds_contact(&entities, "Mate", "Bogey"));
  }

  /// Battle Network "enables a ship to hand off target sensor detection data
  /// to all desired ships within the specified range" (High Guard p. 73) --
  /// so the host stops paying a point per ship, which is the whole value of
  /// it to a carrier with a squadron out.
  #[test]
  fn battle_network_feeds_a_squadron_on_one_program() {
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    {
      let picket = entities.ships.get_mut("Picket").unwrap();
      picket.current_computer = 10;
      // Every point spent on the program itself, so nothing is left to buy
      // links with the usual rule.
      picket.software = vec![Software::new(SoftwareKind::BattleNetwork, 2)];
      picket.software_running = vec![Software::new(SoftwareKind::BattleNetwork, 2)];
      assert_eq!(picket.bandwidth_spare(), 0);
    }
    entities.sensor_handoff_pass();
    assert!(
      holds_contact(&entities, "Mate", "Bogey"),
      "the program feeds the squadron on its own Bandwidth"
    );
  }

  /// "A hand-off requires one point of available computer Bandwidth from both
  /// the host and recipient ship" (High Guard p. 78).
  #[test]
  fn handoff_needs_bandwidth_at_both_ends() {
    let says = |effects: &[EffectMsg], fragment: &str| {
      effects
        .iter()
        .any(|e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains(fragment)))
    };

    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    entities.ships.get_mut("Mate").unwrap().current_computer = 0;
    let effects = entities.sensor_handoff_pass();
    assert!(
      !holds_contact(&entities, "Mate", "Bogey"),
      "a recipient with no Bandwidth cannot receive"
    );
    assert!(
      says(&effects, "Mate cannot receive a sensor hand-off"),
      "and should be told why rather than failing quietly"
    );

    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    entities.ships.get_mut("Picket").unwrap().current_computer = 0;
    let effects = entities.sensor_handoff_pass();
    assert!(
      !holds_contact(&entities, "Mate", "Bogey"),
      "a host with no Bandwidth cannot send"
    );
    assert!(
      says(&effects, "Picket cannot hand off its sensor picture"),
      "and should be told why rather than failing quietly"
    );
  }

  /// The Bandwidth warnings are only worth printing when a hand-off was really
  /// on offer -- otherwise every quiet ship nags every round for nothing.
  #[test]
  fn no_bandwidth_warning_when_there_was_nothing_to_share() {
    // A host with the setting on but no contacts of its own.
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    {
      let picket = entities.ships.get_mut("Picket").unwrap();
      picket.current_computer = 0;
      picket.contacts.clear();
    }
    assert!(
      entities.sensor_handoff_pass().is_empty(),
      "a host with nothing to share should say nothing"
    );

    // A recipient that already holds everything the host could offer.
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    {
      let picket_contacts = entities.ships.get("Picket").unwrap().contacts.clone();
      let mate = entities.ships.get_mut("Mate").unwrap();
      mate.current_computer = 0;
      mate.contacts = picket_contacts;
    }
    assert!(
      entities.sensor_handoff_pass().is_empty(),
      "a recipient that would gain nothing should not be warned"
    );
  }

  /// A ship loaded from a scenario file gets its Bandwidth from its design.
  ///
  /// Regression: `current_computer` was set only in `Ship::new`, and was the one
  /// `current_*` field missing from `fixup_current_values`. A ship whose JSON
  /// omitted the key -- which is every ship hand-added to a scenario file --
  /// therefore loaded with Bandwidth 0 and could neither send nor receive a
  /// hand-off, silently, while its design said 5. Every hand-off test above
  /// builds ships through `add_ship`, so none of them saw it.
  #[test_log::test(tokio::test)]
  async fn handoff_works_for_ships_loaded_without_a_computer_rating() {
    config_test_ship_templates().await;

    // Note what is NOT here: no `current_computer` on either ship.
    let scenario = json!({"ships":[
        {"name":"Picket","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],
         "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
         "team":"Red","handoff_sensors":true,"contacts":["Bogey"]},
        {"name":"Mate","position":[1.0e6,0.0,0.0],"velocity":[0.0,0.0,0.0],
         "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
         "team":"Red"},
        {"name":"Bogey","position":[2.0e6,0.0,0.0],"velocity":[0.0,0.0,0.0],
         "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer"}]});

    let mut entities = Entities::parse_bytes_with_ship_templates(
      scenario.to_string().as_bytes(),
      "handoff.json",
      get_ship_templates_snapshot(),
    )
    .unwrap();

    for name in ["Picket", "Mate"] {
      let ship = entities.ships.get(name).unwrap();
      assert_eq!(
        ship.current_computer, ship.design.computer,
        "{name} should take its Bandwidth from its design"
      );
      assert!(ship.current_computer > 0, "the test design must have a computer");
    }

    // A loaded ship also comes up running its design's software, and a
    // Buccaneer's Jump Control fills its small computer -- which is the
    // rule working, not a fault: a point of Bandwidth has to be found at
    // each end (High Guard p. 78). Shut it down and the link is there.
    for name in ["Picket", "Mate"] {
      let ship = entities.ships.get_mut(name).unwrap();
      ship.software_running.clear();
      assert!(ship.bandwidth_spare() > 0, "{name} should have Bandwidth free now");
    }

    entities.sensor_handoff_pass();
    assert!(
      holds_contact(&entities, "Mate", "Bogey"),
      "a loaded ship with a design computer rating should be able to host a hand-off"
    );
  }

  /// A hand-off cannot convey a contact the recipient could not hold.
  ///
  /// Regression: the link's range was checked, the contact's was not. A picket
  /// close to the quarry shared it with a team-mate 60,000 km away, the
  /// detection pass dropped it as out of range, the hand-off pass re-shared it,
  /// and the contact sat beyond Very Long indefinitely.
  #[test]
  fn handoff_does_not_convey_a_contact_beyond_the_recipients_distant() {
    // Picket at the origin with the Bogey close by. The mate is placed so the
    // link to the picket holds (inside Distant) but the Bogey itself is not.
    let place_mate = |x: f64| {
      let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
      entities.ships.get_mut("Mate").unwrap().set_position(Vec3::new(x, 0.0, 0.0));
      entities.sensor_handoff_pass();
      holds_contact(&entities, "Mate", "Bogey")
    };
    // Bogey is at +2.0e6. Mate at -4.9e7: link is 4.9e7 (holds), Bogey is 5.1e7 (Distant).
    assert!(
      !place_mate(-4.9e7),
      "a contact beyond the recipient's Distant must not be handed to it"
    );
    // Mate at -4.7e7: link 4.7e7, Bogey 4.9e7 -- both inside Distant.
    assert!(place_mate(-4.7e7), "and inside it the hand-off still works");
  }

  /// "If one or more of the ships in a hand-off strays beyond Distant range,
  /// the connection is lost."
  #[test]
  fn handoff_breaks_beyond_distant() {
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    entities.ships.get_mut("Mate").unwrap().set_position(Vec3::new(6.0e7, 0.0, 0.0));
    entities.sensor_handoff_pass();
    assert!(
      !holds_contact(&entities, "Mate", "Bogey"),
      "the link should not reach past Distant"
    );
  }

  /// A named ship's crew lives on its design, and a scenario inherits it.
  ///
  /// HMS Executor is one hull with one crew, but her skills were restated in
  /// every scenario and had drifted into three different crews. The design is
  /// now the single source; a scenario that states its own `crew` still wins,
  /// so a wounded or replacement crew stays expressible.
  #[test_log::test(tokio::test)]
  async fn a_scenario_inherits_its_design_crew_but_can_override_it() {
    config_test_ship_templates().await;
    let templates = get_ship_templates_snapshot();
    let design = templates.get("HMS Executor").expect("Executor design");
    let from_design = design.crew_skills.clone().expect("Executor names her crew");
    assert!(from_design.get_sensors() > 0, "the fixture must have a non-default crew");

    let parse = |json: serde_json::Value| {
      Entities::parse_bytes_with_ship_templates(json.to_string().as_bytes(), "crew.json", get_ship_templates_snapshot())
        .unwrap()
    };

    // No `crew` key: the design's crew comes aboard.
    let inherited = parse(json!({"ships":[
      {"name":"Executor","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],
       "plan":[[[0.0,0.0,0.0],50000]],"design":"HMS Executor"}]}));
    let ship = inherited.ships.get("Executor").unwrap();
    assert_eq!(
      ship.get_crew().get_sensors(),
      from_design.get_sensors(),
      "a scenario that names no crew should fly with the design's"
    );
    assert_eq!(ship.get_crew().get_gunnery(0), from_design.get_gunnery(0));

    // An explicit crew wins -- including one deliberately less skilled than the
    // design's, which is the case an all-zero default could never express.
    let overridden = parse(json!({"ships":[
      {"name":"Executor","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],
       "plan":[[[0.0,0.0,0.0],50000]],"design":"HMS Executor",
       "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery":[]}}]}));
    let ship = overridden.ships.get("Executor").unwrap();
    assert_eq!(
      ship.get_crew().get_sensors(),
      0,
      "a stated crew should override the design's, even an untrained one"
    );
  }

  /// A worked example: Tai'ao looking at HMS Executor in Treasure 1.
  ///
  /// The net DM is +9 against an Advanced-stealth hull three TLs above the
  /// observer, which reads as impossible until it is itemised. It is not: the
  /// -9 that stealth and TL are worth is simply outweighed by a target under
  /// 5G thrust, running active sensors, shooting, and hot from its criticals.
  /// Pinned because the arithmetic looked wrong enough to be worth checking.
  #[test_log::test(tokio::test)]
  async fn the_detection_dm_shows_its_working() {
    config_test_ship_templates().await;
    let templates = get_ship_templates_snapshot();
    let mut entities = Entities::default();
    entities.add_ship(
      "Tai'ao".to_string(),
      Vec3::zero(),
      Vec3::zero(),
      templates.get("Tai'ao").expect("Tai'ao design"),
      None,
      None,
    );
    entities.add_ship(
      "HMS Executor".to_string(),
      Vec3::new(2.4e6, 0.0, 0.0),
      Vec3::zero(),
      templates.get("HMS Executor").expect("Executor design"),
      None,
      None,
    );

    {
      let executor = entities.ships.get_mut("HMS Executor").unwrap();
      executor.plan = FlightPlan::acceleration(Vec3::new(5.0 * G, 0.0, 0.0));
      executor.crit_level[0] = 4; // criticals totalling severity 4
      assert_eq!(executor.thrust_in_g(), 5);
    }
    {
      // Pinned here rather than read from the design. This test documents a
      // rules question -- how eight terms sum to a DM that looks impossible --
      // and must not start failing because the scenario was rebalanced.
      let taiao = entities.ships.get_mut("Tai'ao").unwrap();
      taiao.set_crew(serde_json::from_value(json!({"sensors": 4})).unwrap());
    }

    let target = entities.ships.get("HMS Executor").unwrap().clone();
    let fired = HashSet::from(["HMS Executor".to_string()]);
    let terms = entities.detection_dm_terms("Tai'ao", "HMS Executor", &target, &fired);
    let named: HashMap<&str, i16> = terms.iter().copied().collect();

    // What Tai'ao brings: Military sensors are the baseline grade, and her
    // sensop is skilled.
    assert_eq!(named["sensor grade"], 0);
    assert_eq!(named["sensor skill"], 4);
    // What should be hiding Executor, and very nearly does.
    assert_eq!(named["TL"], 0, "a lower-TL observer gets no bonus, only no penalty");
    assert_eq!(named["stealth"], -6);
    assert_eq!(named["stealth TL"], -3, "DM-1 per TL the stealthed target is above");
    // What gives her away anyway.
    assert_eq!(named["active sensors"], 2);
    assert_eq!(named["thrust"], 5);
    assert_eq!(named["power plant"], 1);
    assert_eq!(named["firing"], 2);
    assert_eq!(named["damage heat"], 4);
    assert_eq!(named["transmitting"], 0, "Executor is not squawking");

    assert_eq!(
      entities.detection_dm("Tai'ao", "HMS Executor", &target, &fired),
      9,
      "the observed net DM"
    );
  }

  /// Every scenario that ships with the repo still loads.
  ///
  /// A scenario that fails to parse does not announce itself -- the loader logs
  /// and moves on, so the only symptom is the file quietly missing from the
  /// picker. That has already happened once, when adding `owner` to `MetaData`
  /// dropped every older file until the field was defaulted. This walks the
  /// whole directory so a new scenario, or a new required field, cannot break
  /// one unnoticed.
  /// Every ship in every bundled scenario comes up with the software its
  /// design carries. A scenario states no software, serde fills an empty
  /// list, and a ship that keeps that list has a computer it cannot run
  /// anything on -- which is what "no software aboard" on the console means.
  #[test_log::test(tokio::test)]
  async fn bundled_scenario_ships_come_with_their_software() {
    config_test_ship_templates().await;

    let mut checked = 0;
    for entry in fs::read_dir("./scenarios").expect("scenarios directory") {
      let path = entry.expect("readable entry").path();
      if path.extension().is_none_or(|e| e != "json") {
        continue;
      }
      let name = path.display().to_string();
      let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{name}: unreadable: {e}"));
      let entities = Entities::parse_bytes_with_ship_templates(&bytes, &name, get_ship_templates_snapshot())
        .unwrap_or_else(|e| panic!("{name}: failed to load: {e}"));
      for (ship_name, ship) in &entities.ships {
        if ship.design.software.is_empty() {
          continue;
        }
        assert!(
          !ship.software.is_empty(),
          "{name}: {ship_name} ({}) sailed without the software its design carries",
          ship.design.name
        );
        checked += 1;
      }
    }
    assert!(checked > 0, "no ships with software found -- has the fixture moved?");
  }

  /// A game is a copy of its scenario, and keeps the scenario's details: its
  /// name, description, owner, file, and round limit.
  #[test_log::test(tokio::test)]
  async fn a_copy_keeps_the_scenarios_details() {
    config_test_ship_templates().await;
    let name = "./tests/scenarios/round-limit.json";
    let bytes = fs::read(name).expect("the scenario lesson's scenario");
    let mut scenario = Entities::parse_bytes_with_ship_templates(&bytes, name, get_ship_templates_snapshot()).unwrap();
    scenario.filename = "tutorial-9-scenario.json".to_string();
    assert_eq!(scenario.metadata.rounds, Some(8));

    let game = scenario.deep_copy().unwrap();
    assert_eq!(game.metadata, scenario.metadata);
    assert_eq!(game.filename, "tutorial-9-scenario.json");
  }

  /// House rule: no DM under 10 km/s relative to the nearest star, then -1
  /// at 10, -2 at 100, -3 at 1,000, -4 at 10,000. A gas giant is no star,
  /// and a starless scenario has no DM.
  #[test]
  fn a_fast_ship_jumps_worse() {
    let mut entities = Entities::new();
    let none = entities.jump_speed_dm(Vec3::zero(), Vec3::new(5e6, 0.0, 0.0));
    assert_eq!(none, 0, "no star, no DM");

    entities
      .add_planet(
        "Giant".to_string(),
        Vec3::zero(),
        "!jupiter".to_string(),
        None,
        7e7,
        1.9e27,
        vec![],
      )
      .unwrap();
    assert_eq!(
      entities.jump_speed_dm(Vec3::zero(), Vec3::new(5e6, 0.0, 0.0)),
      0,
      "a gas giant is no star"
    );

    entities
      .add_planet(
        "Near".to_string(),
        Vec3::new(1e12, 0.0, 0.0),
        "#ffffff".to_string(),
        None,
        7e8,
        2e30,
        vec![],
      )
      .unwrap();
    entities
      .add_planet(
        "Far".to_string(),
        Vec3::new(-1e13, 0.0, 0.0),
        "#ffffff".to_string(),
        None,
        7e8,
        2e30,
        vec![],
      )
      .unwrap();
    entities.planets.get_mut("Near").unwrap().set_velocity(Vec3::new(1e6, 0.0, 0.0));
    let dm = |speed_kms: f64| entities.jump_speed_dm(Vec3::zero(), Vec3::new(1e6 + speed_kms * 1000.0, 0.0, 0.0));
    assert_eq!(dm(0.0), 0, "at rest against the nearest star");
    assert_eq!(dm(9.9), 0);
    assert_eq!(dm(10.0), -1);
    assert_eq!(dm(99.0), -1);
    assert_eq!(dm(100.0), -2);
    assert_eq!(dm(1_000.0), -3);
    assert_eq!(dm(11_000.0), -4, "6G all the way out from Salif");

    // Her crew see it before they try: a jump-capable ship's speed and DM go
    // out with the world, and one with no jump drive is told nothing.
    let jumper = Arc::new(ShipDesignTemplate {
      jump: 2,
      ..Default::default()
    });
    let fast = Vec3::new(1e6 + 150_000.0, 0.0, 0.0);
    entities.add_ship("Courier".to_string(), Vec3::zero(), fast, &jumper, None, None);
    entities.add_ship(
      "Fighter".to_string(),
      Vec3::zero(),
      fast,
      &Arc::new(ShipDesignTemplate {
        jump: 0,
        ..Default::default()
      }),
      None,
      None,
    );
    let sent = serde_json::to_value(&entities).unwrap();
    assert_eq!(sent["jump_speed"]["Courier"]["star"], "Near");
    assert_eq!(sent["jump_speed"]["Courier"]["dm"], -2);
    assert!((sent["jump_speed"]["Courier"]["speed"].as_f64().unwrap() - 150_000.0).abs() < 1.0);
    assert!(sent["jump_speed"].get("Fighter").is_none());
  }

  /// The missiles lesson opens with Raider's salvo already inbound, which
  /// only works if a scenario's missiles survive loading.
  #[test_log::test(tokio::test)]
  async fn the_missiles_lesson_starts_with_missiles_inbound() {
    config_test_ship_templates().await;
    let name = "./scenarios/tutorial-5-missiles.json";
    let bytes = fs::read(name).expect("the missiles lesson's scenario");
    let entities = Entities::parse_bytes_with_ship_templates(&bytes, name, get_ship_templates_snapshot()).unwrap();
    assert_eq!(entities.missiles.len(), 2);
    assert!(entities.ships.contains_key("Warden"));
    for missile in entities.missiles.values() {
      assert_eq!(missile.source, "Raider");
      assert_eq!(missile.target, "Warden");
    }
  }

  #[test_log::test(tokio::test)]
  async fn every_bundled_scenario_loads() {
    config_test_ship_templates().await;

    let mut checked = 0;
    for entry in fs::read_dir("./scenarios").expect("scenarios directory") {
      let path = entry.expect("readable entry").path();
      if path.extension().is_none_or(|e| e != "json") {
        continue;
      }
      let name = path.display().to_string();
      let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{name}: unreadable: {e}"));
      let entities = Entities::parse_bytes_with_ship_templates(&bytes, &name, get_ship_templates_snapshot())
        .unwrap_or_else(|e| panic!("{name}: failed to load: {e}"));
      assert!(
        !entities.ships.is_empty() || !entities.planets.is_empty(),
        "{name}: loaded but is empty, which usually means the shape is wrong rather than the syntax"
      );
      // A post names a body the scenario has.
      for ship in entities.ships.values() {
        if let Some(post) = &ship.post {
          assert!(
            entities.post_position(post).is_some(),
            "{name}: {} holds {post:?}, which is not in the scenario",
            ship.get_name()
          );
        }
      }
      checked += 1;
    }
    assert!(checked > 0, "no scenarios found to check -- has the directory moved?");
  }

  /// A ship added aboard a carrier goes into a berth, off the plot, and can
  /// be given the squadron she will launch into while she is there.
  #[tokio::test]
  async fn a_ship_added_aboard_goes_into_a_berth() {
    config_test_ship_templates().await;
    let templates = get_ship_templates_snapshot();
    let wind = templates.get("Strike Carrier - Wind").unwrap();
    let fighter = templates.get("Light Fighter").unwrap();
    let mut entities = Entities::new();
    entities.add_ship("Sirocco".to_string(), Vec3::zero(), Vec3::zero(), wind, None, None);
    entities.add_ship("Gale 01".to_string(), Vec3::zero(), Vec3::zero(), fighter, None, None);
    entities.add_ship("Gale 02".to_string(), Vec3::zero(), Vec3::zero(), fighter, None, None);

    // Refused: herself, a ship with no berths, a ship that is not there, a
    // craft too big for any berth.
    assert!(entities.berth_check("Sirocco", "Sirocco", 75_000).is_err());
    assert!(entities.berth_check("Sirocco", "Gale 01", 75_000).is_err());
    assert!(entities.berth_check("Gale 01", "Mistral", 10).is_err());
    assert!(entities.berth_check("Gale 01", "Sirocco", 50).is_err());
    assert!(entities.berth_check("Gale 01", "Sirocco", 10).is_ok());

    entities.embark_ship("Gale 01", "Sirocco").unwrap();
    assert!(!entities.ships.contains_key("Gale 01"));
    {
      let carrier = &entities.ships["Sirocco"];
      let craft = carrier.embarked.iter().find(|craft| craft.get_name() == "Gale 01").unwrap();
      assert_eq!(craft.carrier.as_deref(), Some("Sirocco"));
      assert!(craft.aboard.is_none());
      assert_eq!(carrier.berths_free().len(), 79);
    }

    // The squadron reaches her through her carrier, and counts her.
    let reply = entities
      .set_squadron(&["Gale 01".to_string(), "Gale 02".to_string()], Some("Wind Wing 1"))
      .unwrap();
    assert_eq!(reply, "2 ship(s) joined Wind Wing 1.");
    let aboard_squadron = entities.ships["Sirocco"]
      .embarked
      .iter()
      .find(|craft| craft.get_name() == "Gale 01")
      .and_then(|craft| craft.squadron.clone());
    assert_eq!(aboard_squadron.as_deref(), Some("Wind Wing 1"));
    assert_eq!(entities.ships["Gale 02"].squadron.as_deref(), Some("Wind Wing 1"));
    entities.set_squadron(&["Gale 01".to_string()], None).unwrap();
    let left = entities.ships["Sirocco"].embarked[0].squadron.clone();
    assert!(left.is_none());
  }

  /// The band sets the to-hit modifier, so a change is worth saying even when
  /// nothing is rolled -- and for an unstealthed target nothing ever is.
  #[test]
  fn a_range_band_change_is_reported_to_whoever_holds_the_contact() {
    let band_lines = |effects: &[EffectMsg]| {
      effects
        .iter()
        .filter_map(|e| match e {
          EffectMsg::Message { .. } if e.rendered().contains("now at") => Some(e.rendered()),
          _ => None,
        })
        .collect::<Vec<_>>()
    };

    // No stealth, so the contact is never re-rolled: any message here is the
    // band change itself and nothing else.
    let mut entities = detection_pair(None, 1.0e6);
    let snapshot = entities.ship_deep_copy();
    entities
      .ships
      .get_mut("Quarry")
      .unwrap()
      .set_position(Vec3::new(5.0e6, 0.0, 0.0));

    let mut rng = SmallRng::seed_from_u64(7);
    let effects = entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);
    let lines = band_lines(&effects);
    assert!(
      lines.iter().any(|l| l == "Seeker: Quarry now at Medium range (was Short)."),
      "the observer holding the contact should be told the band moved, got {lines:?}"
    );

    // Closing again is reported too: you want to know when your own to-hit
    // improves, not only when a contact is at risk.
    let snapshot = entities.ship_deep_copy();
    entities
      .ships
      .get_mut("Quarry")
      .unwrap()
      .set_position(Vec3::new(1.0e6, 0.0, 0.0));
    let effects = entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);
    assert!(
      band_lines(&effects)
        .iter()
        .any(|l| l == "Seeker: Quarry now at Short range (was Medium)."),
      "closing the range should be reported as well as opening it"
    );
  }

  /// You cannot judge the range to a ship you cannot see, and saying so anyway
  /// would hand a player the position of ships they have no contact on.
  #[test]
  fn no_range_band_report_without_a_contact() {
    let mut entities = detection_pair(None, 1.0e6);
    for name in ["Seeker", "Quarry"] {
      entities.ships.get_mut(name).unwrap().contacts.clear();
    }
    // Dark on both sides, so nothing is acquired during the pass either.
    for name in ["Seeker", "Quarry"] {
      entities.ships.get_mut(name).unwrap().set_emissions(Some(false), None);
    }
    let snapshot = entities.ship_deep_copy();
    entities
      .ships
      .get_mut("Quarry")
      .unwrap()
      .set_position(Vec3::new(5.0e6, 0.0, 0.0));

    let mut rng = SmallRng::seed_from_u64(7);
    let effects = entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);
    assert!(
      !effects
        .iter()
        .any(|e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains("now at"))),
      "a ship with no contact should not be told the range, got {effects:?}"
    );
  }

  /// When a fleet closes, an observer sees many contacts cross the same band
  /// at once. They share one line, so a hundred ships a side do not make
  /// thousands of lines a round.
  #[test]
  fn contacts_that_move_band_together_share_a_line() {
    let mut entities = detection_pair(None, 1.0e6);
    let plain = Arc::new(ShipDesignTemplate::default());
    entities.add_ship(
      "Decoy".to_string(),
      Vec3::new(1.0e6, 1.0e3, 0.0),
      Vec3::zero(),
      &plain,
      None,
      None,
    );
    entities.establish_initial_contacts();
    let snapshot = entities.ship_deep_copy();
    for name in ["Quarry", "Decoy"] {
      let ship = entities.ships.get_mut(name).unwrap();
      let y = ship.get_position().y;
      ship.set_position(Vec3::new(5.0e6, y, 0.0));
    }

    let mut rng = SmallRng::seed_from_u64(7);
    let effects = entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);
    let seeker_lines: Vec<String> = effects
      .iter()
      .filter(|e| matches!(e, EffectMsg::Message { ship, .. } if ship.name == "Seeker"))
      .map(EffectMsg::rendered)
      .filter(|line| line.contains("now at"))
      .collect();
    assert_eq!(
      seeker_lines,
      vec!["Seeker: Decoy and Quarry now at Medium range (was Short).".to_string()],
      "both moved the same band, so one line"
    );
  }

  /// Checks that could not fail are gathered per observer; one on its own, or
  /// any that could have failed, keeps its own line and arithmetic.
  #[test]
  fn checks_that_cannot_fail_share_a_line() {
    let seeker = "Seeker".to_string();
    let (a, b, c) = ("Alpha".to_string(), "Bravo".to_string(), "Charlie".to_string());
    let check = |target: &str| detection_roll_effect("Seeker", target, 7, 9, 16, "contact", &[]);
    let effects = Entities::sure_check_effects(&[
      (&seeker, &a, 9, check("Alpha")),
      (&seeker, &b, 7, check("Bravo")),
      (&c, &a, 8, detection_roll_effect("Charlie", "Alpha", 3, 8, 11, "contact", &[])),
    ]);
    assert_eq!(effects.len(), 2, "{effects:?}");
    assert_eq!(effects[0].rendered(), "Seeker sensor checks on Alpha and Bravo: contact.");
    assert!(
      matches!(&effects[0], EffectMsg::Message { roll: Some(roll), succeeded: Some(true), .. }
        if roll.contains("lowest DM +7") && roll.contains("at least 9")),
      "{:?}",
      effects[0]
    );
    assert_eq!(effects[1].rendered(), "Charlie sensor check on Alpha: contact.");
  }

  /// A captain can put the sensop's attention on one particular check.
  /// Detection is free and happens anyway — the boost is what leadership buys,
  /// and it is aimed at a specific pair rather than at the ship in general.
  #[test]
  fn a_captain_can_boost_one_detection_check() {
    use crate::action::BoostTarget;

    let run = |boost: bool| {
      let mut entities = detection_pair(Some(crate::ship::Stealth::Advanced), 1.0e6);
      entities.ships.get_mut("Seeker").unwrap().contacts.clear();
      let snapshot = entities.ship_deep_copy();
      let mut map = BoostMap::default();
      if boost {
        map.insert(BoostTarget::Detection {
          ship: "Seeker".to_string(),
          target: "Quarry".to_string(),
        });
      }
      let mut rng = SmallRng::seed_from_u64(11);
      entities
        .detection_pass(&snapshot, &HashSet::new(), &map, &mut rng)
        .iter()
        .find_map(|e| match e {
          EffectMsg::Message { roll, .. } if e.rendered().contains("sensor check on") => {
            Some(format!("{} {}", e.rendered(), roll.clone().unwrap_or_default()))
          }
          _ => None,
        })
        .expect("a check should be reported")
    };

    // Same seed, so the dice match and only the DM moves.
    assert_ne!(run(false), run(true), "the boost should change the check");
  }

  /// Every check actually rolled is reported, hit or miss, with the arithmetic
  /// shown. A referee watching a ship stay hidden needs to know whether the
  /// rolls were close or whether it was never findable.
  #[test]
  fn detection_reports_the_roll_and_the_result() {
    let mut entities = detection_pair(Some(crate::ship::Stealth::Advanced), 1.0e6);
    let snapshot = entities.ship_deep_copy();
    let mut rng = SmallRng::seed_from_u64(3);

    let effects = entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);

    let check = effects
      .iter()
      .find_map(|e| match e {
        EffectMsg::Message { roll, .. } if e.rendered().contains("sensor check on") => {
          Some(format!("{} {}", e.rendered(), roll.clone().unwrap_or_default()))
        }
        _ => None,
      })
      .expect("the attempt should be reported");

    assert!(check.contains("Seeker sensor check on Quarry"), "{check}");
    assert!(check.contains("roll "), "the roll should be shown: {check}");
    assert!(check.contains(" = "), "the total should be shown: {check}");
    assert!(check.contains("vs 8"), "the target number should be shown: {check}");
    assert!(
      check.contains("no contact") || check.contains("contact."),
      "the outcome should be shown: {check}"
    );
  }

  /// Nothing is reported for a check that was never made — out of range, or the
  /// observer running dark — so the log does not fill with non-events.
  #[test]
  fn no_roll_is_reported_when_no_check_is_made() {
    // Observer dark: it cannot acquire, so there is nothing to roll.
    let mut entities = detection_pair(Some(crate::ship::Stealth::Basic), 1.0e6);
    entities.ships.get_mut("Seeker").unwrap().set_emissions(Some(false), None);
    let snapshot = entities.ship_deep_copy();
    let mut rng = SmallRng::seed_from_u64(3);

    let effects = entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);

    assert!(
      !effects
        .iter()
        .any(|e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains("sensor check on"))),
      "a ship running dark makes no check, so it should report none: {effects:#?}"
    );
  }

  /// A missile outliving its target must not take the scenario down with it.
  ///
  /// The missile resolves its target by name on every deep copy, and the live
  /// state is deep-copied to answer any request for entities — so one orphan
  /// made every request fail. The client stopped receiving updates and sat on
  /// stale state, still showing the destroyed ship as alive and targetable.
  #[test]
  fn a_missile_outliving_its_target_does_not_break_the_scenario() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship("Shooter".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.add_ship(
      "Doomed".to_string(),
      Vec3::new(1.0e6, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities
      .launch_missile(
        "Shooter",
        "Doomed",
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 1),
        1,
      )
      .expect("(test) launch");
    assert_eq!(entities.missiles.len(), 1);

    // The target dies with the missile still in flight.
    entities.ships.remove("Doomed");

    let effects = entities.prune_orphaned_missiles();
    assert!(entities.missiles.is_empty(), "the orphan should be dropped");
    assert_eq!(effects.len(), 1, "and reported, not silently vanished");
    assert!(matches!(effects[0], EffectMsg::ExhaustedMissile { .. }));

    entities.deep_copy().expect("entities must still be readable");
  }

  /// A file that leaves `offline` out gets a ship as her design has her, with
  /// the hologram projector off. One that states it, even as an empty list, is
  /// taken at its word, and so is a game saved with everything running.
  #[test]
  fn a_loaded_ship_has_her_features_off_unless_the_file_says_otherwise() {
    use crate::ship::PowerSystem;
    let design = ShipDesignTemplate {
      name: "Harrier".to_string(),
      displacement: 200,
      power: 260,
      features: vec![crate::ship::ShipFeature {
        name: "Holographic hull".to_string(),
        power: 100,
        default_on: false,
        kind: Some(crate::ship::FeatureKind::HolographicHull),
      }],
      ..ShipDesignTemplate::default()
    };
    let designs = Arc::new(ShipTemplateTable::from([(design.name.clone(), Arc::new(design))]));
    let load = |bytes: &[u8]| Entities::parse_bytes_with_ship_templates(bytes, "test.json", designs.clone()).unwrap();
    let file = |stated: Option<serde_json::Value>| {
      let mut ship = json!({"name": "Executor", "position": [0, 0, 0], "velocity": [0, 0, 0],
        "plan": [[[0, 0, 0], 0]], "design": "Harrier"});
      if let Some(offline) = stated {
        ship["offline"] = offline;
      }
      json!({"ships": [ship], "missiles": [], "planets": []}).to_string()
    };
    let hologram = |entities: &Entities| entities.ships["Executor"].is_online(PowerSystem::Feature(0));

    assert!(!hologram(&load(file(None).as_bytes())), "not stated: as the design has it");
    assert!(!hologram(&load(file(Some(json!([{"Feature": 0}]))).as_bytes())));
    assert!(hologram(&load(file(Some(json!([{"Weapon": 0}]))).as_bytes())));

    let running = load(file(Some(json!([]))).as_bytes());
    assert!(hologram(&running), "an empty list has everything on");
    assert!(
      hologram(&load(&running.to_scenario_file_json().unwrap())),
      "and saving keeps it so"
    );
  }

  /// Belt and braces: even if an orphan does reach the live state, copying it
  /// heals rather than fails. Losing a missile beats losing the session.
  #[test]
  fn deep_copy_heals_an_orphaned_missile() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship("Shooter".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.add_ship(
      "Doomed".to_string(),
      Vec3::new(1.0e6, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities
      .launch_missile(
        "Shooter",
        "Doomed",
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 1),
        1,
      )
      .expect("(test) launch");
    entities.ships.remove("Doomed");

    // No pruning first: this is the path that used to return Err and take every
    // request for entities down with it.
    let copy = entities.deep_copy().expect("a stray missile must not break the copy");
    assert!(copy.missiles.is_empty());
    assert!(copy.ships.contains_key("Shooter"));
  }

  /// Renaming a ship has to follow the missiles flying at it, or they are left
  /// pointing at a name nothing answers to.
  #[test]
  fn renaming_a_ship_follows_missiles_targeting_it() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship("Shooter".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.add_ship(
      "Quarry".to_string(),
      Vec3::new(1.0e6, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities
      .launch_missile(
        "Shooter",
        "Quarry",
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 1),
        1,
      )
      .expect("(test) launch");

    entities.rename("Quarry", "Zulu").expect("(test) rename");

    entities.rename("Shooter", "Yankee").expect("(test) rename");

    let missile = entities.missiles.values().next().unwrap();
    assert_eq!(missile.target, "Zulu", "the missile should follow the rename");
    assert_eq!(missile.source, "Yankee", "and so should the credit for it");
    entities.deep_copy().expect("and the scenario stays readable");
  }

  /// Re-pointing a ship at a different design must not leave the old design's
  /// numbers behind. `fixup_current_values` only ever raises a current value,
  /// so a swap to a smaller hull used to keep the larger one's hull, thrust and
  /// sensors, and the ship went on flying at a rating its design cannot reach.
  #[test]
  fn changing_a_design_resets_the_ship_to_it() {
    let mut entities = Entities::default();
    let big = Arc::new(ShipDesignTemplate {
      name: "Big".to_string(),
      hull: 120,
      maneuver: 4,
      sensors: crate::ship::Sensors::Civilian,
      ..ShipDesignTemplate::default()
    });
    let small = Arc::new(ShipDesignTemplate {
      name: "Small".to_string(),
      hull: 40,
      maneuver: 2,
      sensors: crate::ship::Sensors::Military,
      ..ShipDesignTemplate::default()
    });

    entities.add_ship("Dragon".to_string(), Vec3::zero(), Vec3::zero(), &big, None, None);
    {
      let ship = entities.ships.get("Dragon").unwrap();
      assert_eq!(ship.current_hull, 120);
      assert_eq!(ship.current_maneuver, 4);
    }

    entities.add_ship("Dragon".to_string(), Vec3::zero(), Vec3::zero(), &small, None, None);

    let ship = entities.ships.get("Dragon").unwrap();
    assert_eq!(ship.current_hull, 40, "hull should follow the new design down");
    assert_eq!(ship.current_maneuver, 2, "so should thrust");
    assert_eq!(
      ship.current_sensors,
      crate::ship::Sensors::Military,
      "and the sensor suite, which changes what the ship can find"
    );
  }

  /// A two-ship board for the bridge station tests: Dragon, fully fuelled and
  /// clear to jump, with a contact on Quarry.
  fn bridge_board() -> Entities {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate {
      name: "Dragon".to_string(),
      hull: 120,
      maneuver: 4,
      jump: 2,
      fuel: 100,
      computer: 10,
      // Plant enough to run everything and still jump, which is what the
      // tests below assume a healthy ship can do.
      power: 400,
      // A jump needs the software that plots it, as well as the drive.
      software: vec![crate::software::Software::new(
        crate::software::SoftwareKind::JumpControl,
        2,
      )],
      ..ShipDesignTemplate::default()
    });
    entities.add_ship("Dragon".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.add_ship(
      "Quarry".to_string(),
      Vec3::new(1.0e6, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    let dragon = entities.ships.get_mut("Dragon").unwrap();
    dragon.enable_jump();
    // Jump Control starts stopped on every ship; this one is meant to be
    // ready to jump, so its astrogator has switched it on.
    dragon.set_software_running(Software::new(SoftwareKind::JumpControl, 2), true);
    dragon.contacts = vec!["Quarry".to_string()];
    entities
  }

  /// What goes out to clients shows each ship's next turn as it will be
  /// flown: a ship whose drive holds her against a world's pull goes where
  /// her plan says, one without a pilot falls toward it, and one that will
  /// hit it says so.
  #[test]
  fn next_turn_shows_the_pull_a_drive_cannot_cancel_and_a_coming_crash() {
    let mut entities = Entities::new();
    // 6,000 km across and pulling 1 G at its surface.
    let radius = 6.0e6;
    let mass = G * radius * radius / crate::gravity::G_CONST;
    entities
      .add_planet(
        "World".to_string(),
        Vec3::zero(),
        "blue".to_string(),
        None,
        radius,
        mass,
        vec![],
      )
      .unwrap();
    let design = Arc::new(ShipDesignTemplate {
      maneuver: 2,
      ..Default::default()
    });
    let high = Vec3::new(radius + 2_000_000.0, 0.0, 0.0);
    let low = Vec3::new(radius + 300_000.0, 0.0, 0.0);
    entities.add_ship("Held".to_string(), high, Vec3::zero(), &design, None, None);
    entities.add_ship("Falling".to_string(), high, Vec3::zero(), &design, None, None);
    entities.add_ship("Doomed".to_string(), low, Vec3::zero(), &design, None, None);
    for name in ["Falling", "Doomed"] {
      entities.ships.get_mut(name).unwrap().disable_station(BridgeStation::Pilot);
    }

    let sent = serde_json::to_value(&entities).unwrap();
    let next = |name: &str, what: &str| -> Vec3 {
      let point: Vec<f64> = serde_json::from_value(sent["next_turn"][name][what].clone()).unwrap();
      Vec3::new(point[0], point[1], point[2])
    };

    // Her drive holds her where she is.
    assert_relative_eq!(next("Held", "flown"), next("Held", "planned"), epsilon = 1.0);
    assert_eq!(sent["next_turn"]["Held"].get("impact"), None);
    // Without a pilot she falls toward the world, a long way in a turn.
    let fall = next("Falling", "flown") - next("Falling", "planned");
    assert!(fall.x < -100_000.0, "she falls {fall:?}");
    // 300 km up she hits the surface before the turn is out.
    assert_eq!(sent["next_turn"]["Doomed"]["impact"], "World");
    assert_relative_eq!((low + next("Doomed", "flown")).magnitude(), radius, max_relative = 1e-3);
    // And the panel line names the world for all three.
    for name in ["Held", "Falling", "Doomed"] {
      assert_eq!(sent["gravity"][name]["body"], "World");
    }
    assert_relative_eq!(sent["gravity"]["Falling"]["burn"].as_f64().unwrap(), 0.0);
  }

  /// A 2 G ship 1,500 km above a world 6,000 km across that pulls 1 G at
  /// its surface, burning straight at it: two turns from the ground.
  fn diving_at_a_world(safeties_off: bool) -> Entities {
    let mut entities = Entities::new();
    let radius = 6.0e6;
    entities
      .add_planet(
        "World".to_string(),
        Vec3::zero(),
        "blue".to_string(),
        None,
        radius,
        G * radius * radius / crate::gravity::G_CONST,
        vec![],
      )
      .unwrap();
    let design = Arc::new(ShipDesignTemplate {
      maneuver: 2,
      ..Default::default()
    });
    entities.add_ship(
      "Diver".to_string(),
      Vec3::new(radius + 1.5e6, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    {
      let diver = entities.ships.get_mut("Diver").unwrap();
      diver.safeties_off = safeties_off;
      diver
        .set_flight_plan(&FlightPlan::new((Vec3::new(-2.0 * G, 0.0, 0.0), 50_000).into(), None))
        .unwrap();
    }
    entities
  }

  fn lines(effects: &[EffectMsg]) -> Vec<String> {
    effects
      .iter()
      .filter_map(|effect| match effect {
        EffectMsg::Message { content, .. } => Some(content.clone()),
        _ => None,
      })
      .collect()
  }

  /// With the safeties on, a ship about to fly into a planet has her
  /// computer take the helm and steer clear, and says so.
  #[test]
  fn the_flight_computer_takes_the_helm_before_a_crash() {
    let mut entities = diving_at_a_world(false);
    let mut rng = SmallRng::seed_from_u64(1);
    for _ in 0..6 {
      let snapshot = entities.ship_deep_copy();
      let effects = entities.update_all(&snapshot, &BoostMap::default(), &mut rng);
      let said = lines(&effects);
      assert!(entities.ships.contains_key("Diver"), "she crashed: {said:?}");
    }
    let diver = &entities.ships["Diver"];
    assert_ne!(diver.plan.first().0, Vec3::new(-2.0 * G, 0.0, 0.0), "her plan was changed");
    assert!((diver.get_position().magnitude()) > 6.0e6);
  }

  /// A ship ordered into orbit is flown onto it and then falls round it,
  /// turn after turn, without crashing or drifting off it.
  /// An Earth going round its Sun, with a ship of `thrust` G `height` metres
  /// above it, moving as the world does but for `drift` m/s.
  fn beside_a_world_going_round_its_sun(thrust: u8, height: f64, drift: Vec3) -> Entities {
    let mut entities = Entities::new();
    let radius = 6.371e6;
    let sun = Vec3::new(-1.496e11, 0.0, 0.0);
    entities
      .add_planet("Sun".to_string(), sun, "yellow".to_string(), None, 6.96e8, 1.989e30, vec![])
      .unwrap();
    entities
      .add_planet(
        "World".to_string(),
        Vec3::zero(),
        "blue".to_string(),
        Some("Sun".to_string()),
        radius,
        5.972e24,
        vec![],
      )
      .unwrap();
    entities.check_references().unwrap();
    let moving = entities.planets["World"].get_velocity();
    assert!(moving.magnitude() > 29_000.0, "the world goes round its sun: {moving:?}");
    let design = Arc::new(ShipDesignTemplate {
      maneuver: thrust,
      streamlined: true,
      ..Default::default()
    });
    entities.add_ship(
      "Diver".to_string(),
      Vec3::new(radius + height, 0.0, 0.0),
      moving + drift,
      &design,
      None,
      None,
    );
    entities
  }

  /// Give "Diver" the plan her computer works out to orbit "World"
  /// `altitude` metres up, as Compute and Assign would.
  fn plan_an_orbit(entities: &mut Entities, altitude: f64) -> (gravity::OrbitOrder, gravity::OrbitRoute) {
    let order = gravity::OrbitOrder {
      body: "World".to_string(),
      altitude,
    };
    let diver = &entities.ships["Diver"];
    let thrust = G * f64::from(diver.max_acceleration());
    let route = order
      .route(entities.bodies_ahead(), diver.get_position(), diver.get_velocity(), thrust)
      .expect("the world is there to orbit");
    entities.ships.get_mut("Diver").unwrap().set_flight_plan(&route.plan).unwrap();
    (order, route)
  }

  /// Give "Diver" the plan that lands her on "World", as Compute and Assign
  /// would: the course to a stop above it, then the setting down.
  fn plan_a_landing(entities: &mut Entities) {
    let bodies = entities.bodies_now();
    let world = bodies.iter().find(|body| body.name == "World").unwrap();
    let diver = &entities.ships["Diver"];
    let thrust = G * f64::from(diver.max_acceleration());
    let (mut course, _) = gravity::landing_course(
      &bodies,
      world,
      diver.get_position(),
      diver.get_velocity(),
      thrust,
      &mut gravity::Work::for_one_course(),
    );
    course.plan.push(crate::ship::Operation::SetDown {
      body: "World".to_string(),
    });
    entities.ships.get_mut("Diver").unwrap().set_flight_plan(&course.plan).unwrap();
  }

  /// Play turns until "Diver" has flown the plan `route` gave her and `more`
  /// turns beyond. She must not be lost, nothing must be said about her (her
  /// computer never has to take the helm), and she must fly her plan to
  /// where the computer said it would take her.
  fn fly_the_route(entities: &mut Entities, route: &gravity::OrbitRoute, more: usize) {
    let mut rng = SmallRng::seed_from_u64(1);
    for turn in 0..route.path.len() - 1 + more {
      let snapshot = entities.ship_deep_copy();
      let said = lines(&entities.update_all(&snapshot, &BoostMap::default(), &mut rng));
      assert!(entities.ships.contains_key("Diver"), "she was lost on turn {turn}: {said:?}");
      assert!(said.is_empty(), "turn {turn}: {said:?}");
      // A fall onto an orbit is not a crash to be warned of.
      let warnings = entities.collision_warnings(&entities.bodies_now());
      assert!(warnings.is_empty(), "turn {turn}: {warnings:?}");
      if let Some(planned) = route.path.get(turn + 1) {
        let off = (entities.ships["Diver"].get_position() - planned).magnitude();
        assert!(off < 1000.0, "turn {turn}: {off:.0} m off her planned route");
      }
    }
  }

  /// A ship given the plan onto an orbit flies it as written, ends on the
  /// orbit, and stays there falling round the world with her drive idle.
  #[test]
  fn a_ship_flies_her_plan_onto_an_orbit_and_stays_there() {
    let mut entities = diving_at_a_world(false);
    entities
      .ships
      .get_mut("Diver")
      .unwrap()
      .set_position(Vec3::new(6.0e6 + 1.4e7, 0.0, 0.0));
    let (order, route) = plan_an_orbit(&mut entities, 2.0e6);
    let arrives = route.on_orbit_after.expect("the plan reaches the orbit");
    assert!(arrives < 12.0 * DELTA_TIME_F64, "only after {arrives} s");
    // Everything she will do is in her plan, and it ends in a fall with no end.
    assert_eq!(route.plan.operations().last(), Some(&crate::ship::Operation::drive_idle(None)));
    fly_the_route(&mut entities, &route, 30);
    let diver = &entities.ships["Diver"];
    let bodies = entities.bodies_now();
    assert!(order.holds(&bodies[0], diver.get_position(), diver.get_velocity()));
    assert_relative_eq!(diver.get_position().magnitude(), 8.0e6, max_relative = 0.02);
    assert_eq!(diver.plan.operations(), [crate::ship::Operation::drive_idle(None)]);
    // Held by a flight operation she spends no thrust, but she was spending
    // none: she goes on falling round, and stays on her orbit.
    {
      let diver = entities.ships.get_mut("Diver").unwrap();
      diver.pinned = true;
      for _ in 0..10 {
        assert!(diver.update_among(&bodies).is_none());
      }
      assert!(order.holds(&bodies[0], diver.get_position(), diver.get_velocity()));
      diver.pinned = false;
    }
    // Her crew see the path she falls along, and no counter-burn.
    let sent = serde_json::to_value(&entities).unwrap();
    let report = &sent["gravity"]["Diver"];
    assert_relative_eq!(report["burn"].as_f64().unwrap(), 0.0);
    for end in ["low", "high"] {
      let height = report["falling"][end].as_f64().unwrap();
      assert!((height - 2.0e6).abs() < 0.02 * 8.0e6, "{end} {height}");
    }
  }

  /// A world that goes round its sun curves away from a straight line, and
  /// leaves behind a ship that does not move with it. A plan onto an orbit
  /// round it is still flown as written and ends on the orbit, whether she
  /// starts beside the world, low over it, or far behind and losing ground:
  /// even a ship whose drive barely beats the pull at the orbit's height.
  #[test]
  fn a_plan_onto_an_orbit_holds_round_a_world_that_goes_round_its_sun() {
    let cases = [
      ("beside the world", 1, 1.4172e7, Vec3::zero(), 30.0),
      ("left behind", 1, 1.4172e7, Vec3::new(0.0, 0.0, -27_700.0), 55.0),
      ("low over it", 1, 2.0e6, Vec3::zero(), 30.0),
      ("a strong drive", 4, 1.4172e7, Vec3::zero(), 6.0),
    ];
    for (case, thrust, height, drift, turns) in cases {
      let mut entities = beside_a_world_going_round_its_sun(thrust, height, drift);
      let (order, route) = plan_an_orbit(&mut entities, 6.37e5);
      let arrives = route
        .on_orbit_after
        .unwrap_or_else(|| panic!("{case}: the plan reaches the orbit"));
      assert!(arrives <= turns * DELTA_TIME_F64, "{case}: only after {arrives} s");
      fly_the_route(&mut entities, &route, 60);
      let diver = &entities.ships["Diver"];
      let bodies = entities.bodies_now();
      let world = bodies.iter().find(|body| body.name == "World").unwrap();
      assert!(
        order.holds(world, diver.get_position(), diver.get_velocity()),
        "{case}: {:.0} km up",
        ((diver.get_position() - world.position).magnitude() - world.radius) / 1000.0
      );
    }
  }

  /// A landing is a plan too: the course to a stop above the world, then
  /// the setting down. Flown beside a world that goes round its sun, it
  /// puts her on the ground, where she rides with the world.
  #[test]
  fn a_plan_to_land_sets_her_down_on_a_world_that_goes_round_its_sun() {
    let mut entities = beside_a_world_going_round_its_sun(2, 1.4e7, Vec3::zero());
    plan_a_landing(&mut entities);
    let mut rng = SmallRng::seed_from_u64(1);
    let mut landed_after = None;
    for turn in 0..20 {
      let snapshot = entities.ship_deep_copy();
      let said = lines(&entities.update_all(&snapshot, &BoostMap::default(), &mut rng));
      assert!(entities.ships.contains_key("Diver"), "she crashed: {said:?}");
      if said.iter().any(|line| line.contains("landed on World")) {
        landed_after.get_or_insert(turn);
      }
      if landed_after.is_some() {
        let world = &entities.planets["World"];
        let diver = &entities.ships["Diver"];
        assert!(diver.landed.is_some());
        let up = (diver.get_position() - world.get_position()).magnitude() - world.radius;
        assert!((0.0..1000.0).contains(&up), "{up} m up on turn {turn}");
      }
    }
    assert!(landed_after.is_some_and(|turn| turn < 12), "{landed_after:?}");
  }

  /// A plan that comes to setting her down when she is nowhere near the
  /// ground does not land her: the setting down is struck, and she is told.
  #[test]
  fn a_ship_not_stopped_above_the_ground_is_not_set_down() {
    let mut entities = diving_at_a_world(false);
    entities.ships.get_mut("Diver").unwrap().plan = FlightPlan::of([crate::ship::Operation::SetDown {
      body: "World".to_string(),
    }]);
    let snapshot = entities.ship_deep_copy();
    let said = lines(&entities.update_all(&snapshot, &BoostMap::default(), &mut SmallRng::seed_from_u64(1)));
    assert!(said.iter().any(|line| line.contains("could not set down on World")), "{said:?}");
    let diver = &entities.ships["Diver"];
    assert!(diver.landed.is_none() && diver.plan.empty());
  }

  /// A streamlined ship ordered to land is brought to a stop above the world
  /// and set down; she then rests there, moving with it, until a plan lifts
  /// her off.
  #[test]
  fn a_ship_ordered_to_land_stops_above_the_ground_sets_down_and_lifts_off() {
    let mut entities = diving_at_a_world(false);
    {
      let diver = entities.ships.get_mut("Diver").unwrap();
      diver.design = Arc::new(ShipDesignTemplate {
        maneuver: 2,
        streamlined: true,
        ..Default::default()
      });
      diver.set_position(Vec3::new(6.0e6 + 1.4e7, 0.0, 0.0));
      diver.set_flight_plan(&FlightPlan::default()).unwrap();
    }
    entities.check_can_land("Diver", "World").unwrap();
    plan_a_landing(&mut entities);
    let mut rng = SmallRng::seed_from_u64(1);
    let mut landed_after = None;
    for turn in 0..20 {
      let snapshot = entities.ship_deep_copy();
      let said = lines(&entities.update_all(&snapshot, &BoostMap::default(), &mut rng));
      assert!(entities.ships.contains_key("Diver"), "she crashed: {said:?}");
      assert!(
        !said.iter().any(|line| line.contains("took the helm")),
        "the guard fought the landing on turn {turn}: {said:?}"
      );
      let warnings = entities.collision_warnings(&entities.bodies_now());
      assert!(warnings.is_empty(), "a landing is not a crash, turn {turn}: {warnings:?}");
      if said.iter().any(|line| line.contains("landed on World")) {
        landed_after = Some(turn);
        break;
      }
    }
    let turn = landed_after.expect("she lands");
    assert!(turn < 15, "only after {turn} turns");
    for _ in 0..3 {
      let snapshot = entities.ship_deep_copy();
      entities.update_all(&snapshot, &BoostMap::default(), &mut rng);
      let diver = &entities.ships["Diver"];
      assert_eq!(diver.landed.as_ref().map(|landed| landed.body.as_str()), Some("World"));
      assert_relative_eq!(diver.get_position().magnitude(), 6.0e6 + 100.0, max_relative = 1e-9);
      assert_eq!(diver.get_velocity(), Vec3::zero());
    }
    // A plan straight up lifts her off.
    entities
      .ships
      .get_mut("Diver")
      .unwrap()
      .set_flight_plan(&FlightPlan::new((Vec3::new(2.0 * G, 0.0, 0.0), 360).into(), None))
      .unwrap();
    let snapshot = entities.ship_deep_copy();
    entities.update_all(&snapshot, &BoostMap::default(), &mut rng);
    let diver = &entities.ships["Diver"];
    assert!(diver.landed.is_none(), "she lifted off");
    assert!(diver.get_position().magnitude() > 6.0e6 + 1.0e5, "{:?}", diver.get_position());
  }

  /// Only a streamlined hull with a drive that beats the pull at the surface
  /// can land.
  #[test]
  fn only_a_streamlined_ship_strong_enough_can_land() {
    let mut entities = diving_at_a_world(false);
    let refused = entities.check_can_land("Diver", "World").unwrap_err();
    assert!(refused.contains("streamlined"), "{refused}");
    entities.ships.get_mut("Diver").unwrap().design = Arc::new(ShipDesignTemplate {
      maneuver: 1,
      streamlined: true,
      ..Default::default()
    });
    let refused = entities.check_can_land("Diver", "World").unwrap_err();
    assert!(refused.contains("pull of 1.0 G"), "{refused}");
    assert!(entities.check_can_land("Diver", "Nowhere").is_err());
  }

  /// A ship down on a planet is harder to find.
  #[test]
  fn a_landed_ship_is_harder_to_detect() {
    let entities = diving_at_a_world(false);
    let mut diver = entities.ships["Diver"].clone();
    let observer = diver.clone();
    let quiet = emissions_of(&diver, false);
    assert!(!detection_terms(&observer, &diver, quiet)
      .iter()
      .any(|(name, _)| *name == "landed"));
    diver.landed = Some(crate::gravity::Landed {
      body: "World".to_string(),
      at: Vec3::new(6.0e6 + 100.0, 0.0, 0.0),
    });
    assert!(detection_terms(&observer, &diver, quiet).contains(&("landed", LANDED_DM)));
  }

  /// What goes out to clients warns of the coming crash, and when.
  #[test]
  fn a_coming_crash_is_sent_with_its_turn() {
    let entities = diving_at_a_world(true);
    let sent = serde_json::to_value(&entities).unwrap();
    let warning = &sent["collisions"]["Diver"];
    assert_eq!(warning["body"], "World");
    assert_eq!(warning["turns"], 2);
    assert_eq!(warning["doomed"], false);
  }

  /// With them off, she flies it in.
  #[test]
  fn with_the_safeties_off_she_flies_it_in() {
    let mut entities = diving_at_a_world(true);
    let mut rng = SmallRng::seed_from_u64(1);
    let mut said = Vec::new();
    for _ in 0..3 {
      let snapshot = entities.ship_deep_copy();
      said.extend(lines(&entities.update_all(&snapshot, &BoostMap::default(), &mut rng)));
    }
    assert!(!entities.ships.contains_key("Diver"));
    assert!(said.iter().any(|line| line.contains("crashed into World")), "{said:?}");
  }

  /// The safeties refuse a plan into a planet at Assign, unless she is
  /// already going in, and with them off take anything.
  #[test]
  fn the_safeties_refuse_a_course_into_a_planet() {
    let mut entities = diving_at_a_world(false);
    let dive = FlightPlan::new((Vec3::new(-2.0 * G, 0.0, 0.0), 50_000).into(), None);
    let climb = FlightPlan::new((Vec3::new(2.0 * G, 0.0, 0.0), 50_000).into(), None);
    // She is diving already, so another dive is no worse: allowed.
    assert!(entities.check_plan_is_safe("Diver", &dive).is_ok());
    entities.ships.get_mut("Diver").unwrap().set_flight_plan(&climb).unwrap();
    let refused = entities.check_plan_is_safe("Diver", &dive).unwrap_err();
    assert!(refused.contains("into World"), "{refused}");
    entities.ships.get_mut("Diver").unwrap().safeties_off = true;
    assert!(entities.check_plan_is_safe("Diver", &dive).is_ok());
  }

  /// A ship that cannot burn is warned of, not steered.
  #[test]
  fn a_ship_that_cannot_burn_is_only_warned_of() {
    let mut entities = diving_at_a_world(false);
    entities.ships.get_mut("Diver").unwrap().disable_station(BridgeStation::Pilot);
    let mut rng = SmallRng::seed_from_u64(1);
    let snapshot = entities.ship_deep_copy();
    let said = lines(&entities.update_all(&snapshot, &BoostMap::default(), &mut rng));
    assert!(said.iter().any(|line| line.contains("cannot burn to avoid it")), "{said:?}");
  }

  /// Disabled is out for the round it was hit in and the whole of the next,
  /// then back on its own.
  #[test]
  fn disabled_station_is_out_this_round_and_next() {
    let mut entities = bridge_board();
    {
      let ship = entities.ships.get_mut("Dragon").unwrap();
      ship.set_pilot_actions(Some(2), Some(true)).expect("(test) evade");
      ship.disable_station(BridgeStation::Pilot);
      assert!(!ship.can_accelerate());
      assert_eq!(ship.get_dodge_thrust(), 0, "no evasion without a pilot");
      assert!(!ship.get_assist_gunners(), "and no assisting the gunners");
    }

    entities.tick_bridge_stations();
    assert!(!entities.ships["Dragon"].can_accelerate(), "still out for the next round");

    entities.tick_bridge_stations();
    let ship = &entities.ships["Dragon"];
    assert!(ship.can_accelerate(), "back after that");
    assert_eq!(ship.get_dodge_thrust(), 2, "with the pilot's orders intact");
  }

  /// A ship without its pilot coasts, and keeps the plan for when it has one.
  #[test]
  fn ship_without_a_pilot_coasts() {
    let mut entities = bridge_board();
    {
      let ship = entities.ships.get_mut("Dragon").unwrap();
      ship
        .set_flight_plan(&FlightPlan::new((Vec3::new(0.0, 2.0 * G, 0.0), 10_000).into(), None))
        .expect("(test) plan");
      ship.destroy_station(BridgeStation::Pilot);
    }
    entities.ships.get_mut("Dragon").unwrap().update();

    let ship = entities.ships.get("Dragon").unwrap();
    assert_eq!(ship.get_velocity(), Vec3::zero(), "no burn");
    assert!(!ship.plan.empty(), "the plan waits");
  }

  /// A destroyed station stays out until an engineer repairs the bridge.
  #[test]
  fn bridge_repair_brings_a_destroyed_station_back() {
    let mut entities = bridge_board();
    {
      let ship = entities.ships.get_mut("Dragon").unwrap();
      ship.bridge_hit_destroy(1, BridgeStation::Computer);
      ship.bridge_hit_bandwidth(1, 0);
      // Low, so a 12 on the check clears the crit level's penalty.
      ship.crit_level[ShipSystem::Bridge as usize] = 1;
      ship.tick_bridge_stations();
      assert!(!ship.can_jump(), "destroyed does not tick away");
    }

    // Every die a 6, so the repair succeeds.
    let mut rng = StepRng::new(5, 0);
    let effects = entities.engineer_actions(
      &[(
        "Dragon".to_string(),
        vec![ShipAction::Repair {
          system: ShipSystem::Bridge,
          engineer: 0,
        }],
      )],
      &BoostMap::default(),
      &mut rng,
    );

    let ship = entities.ships.get("Dragon").unwrap();
    assert!(ship.station_working(BridgeStation::Computer));
    assert_eq!(ship.current_computer, 10, "at full Bandwidth");
    assert!(ship.can_jump());
    assert!(
      format!("{effects:?}").contains("Restored: computer Bandwidth back to 10, computer station working again."),
      "{effects:?}"
    );
    assert!(
      format!("{effects:?}").contains("roll 12 DM -1 (damage -1) = 11 vs 8"),
      "the check should be spelled out: {effects:?}"
    );
  }

  /// A repaired drive flies again. The report was a raider with its thrust at
  /// 0(4) whose engineer repaired the crit and stayed dead in the water: the
  /// repair lowered the severity and gave nothing back.
  #[test]
  fn repairing_a_drive_gives_the_thrust_back() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate {
      name: "Threshing Oar".to_string(),
      hull: 200,
      maneuver: 4,
      power: 200,
      ..ShipDesignTemplate::default()
    });
    entities.add_ship("Thrasher".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);

    // Two hits on the drive and one on the plant, as the shooting went.
    let mut rng = StepRng::new(5, 0);
    {
      let ship = entities.ships.get_mut("Thrasher").unwrap();
      crate::combat::apply_crit(1, ShipSystem::Maneuver, ship, &mut rng);
      crate::combat::apply_crit(2, ShipSystem::Maneuver, ship, &mut rng);
      crate::combat::apply_crit(1, ShipSystem::Powerplant, ship, &mut rng);
      assert_eq!(ship.current_maneuver, 2, "two hits, two points of thrust");
      assert_eq!(ship.current_power, 180, "and a tenth of the plant");
      // A crew who can actually fix it.
      let mut crew = Crew::new();
      crew.set_skill(Skills::EngineeringManeuver, 3);
      crew.set_skill(Skills::EngineeringPower, 3);
      ship.set_crew(crew);
    }

    let repair = |entities: &mut Entities, system: ShipSystem| {
      // Every die a 6, so the check succeeds.
      let mut rng = StepRng::new(5, 0);
      entities.engineer_actions(
        &[("Thrasher".to_string(), vec![ShipAction::Repair { system, engineer: 0 }])],
        &BoostMap::default(),
        &mut rng,
      )
    };

    let effects = repair(&mut entities, ShipSystem::Maneuver);
    {
      let ship = entities.ships.get("Thrasher").unwrap();
      assert_eq!(ship.crit_level[ShipSystem::Maneuver as usize], 1);
      assert_eq!(ship.current_maneuver, 3, "the second hit's point comes back");
    }
    assert!(format!("{effects:?}").contains("thrust back to 3"), "{effects:?}");

    // The ship has to be told to try again; one repair is one severity.
    entities.ships.get_mut("Thrasher").unwrap().reset_temporary_bonuses();
    repair(&mut entities, ShipSystem::Maneuver);
    entities.ships.get_mut("Thrasher").unwrap().reset_temporary_bonuses();
    repair(&mut entities, ShipSystem::Powerplant);

    let ship = entities.ships.get("Thrasher").unwrap();
    assert_eq!(ship.current_maneuver, 4, "fully repaired, fully flying");
    assert_eq!(ship.current_power, 200, "and the plant back to its rating");
    assert_eq!(ship.crit_level[ShipSystem::Maneuver as usize], 0);
  }

  /// Each Bridge repair takes off the damage done at the severity it leaves,
  /// most recent first.
  #[test]
  fn bridge_repairs_undo_damage_newest_first() {
    let mut entities = bridge_board();
    let ship = entities.ships.get_mut("Dragon").unwrap();
    ship.bridge_hit_bandwidth(3, 5);
    ship.bridge_hit_destroy(4, BridgeStation::Pilot);
    ship.bridge_hit_destroy(5, BridgeStation::Computer);
    ship.bridge_hit_bandwidth(5, 0);

    // 5 -> 4: the computer comes back, at what it had before the level 5 hit.
    ship.undo_damage(ShipSystem::Bridge, 4);
    assert!(ship.station_working(BridgeStation::Computer));
    assert_eq!(ship.current_computer, 5);
    assert!(!ship.station_working(BridgeStation::Pilot), "the level 4 damage is still there");

    // 4 -> 3: the pilot.
    ship.undo_damage(ShipSystem::Bridge, 3);
    assert!(ship.station_working(BridgeStation::Pilot));
    assert_eq!(ship.current_computer, 5, "Bandwidth still halved");

    // 3 -> 2: the Bandwidth.
    assert_eq!(
      ship.undo_damage(ShipSystem::Bridge, 2),
      vec!["computer Bandwidth back to 10".to_string()]
    );
    assert!(
      ship.damage_log.is_empty(),
      "an undamaged ship has nothing logged: {:?}",
      ship.damage_log
    );
  }

  /// Undoing a destroyed station leaves it destroyed if an earlier hit had
  /// already destroyed it.
  #[test]
  fn undoing_a_second_destroy_keeps_the_first() {
    let mut entities = bridge_board();
    let ship = entities.ships.get_mut("Dragon").unwrap();
    ship.bridge_hit_destroy(4, BridgeStation::Pilot);
    ship.bridge_hit_destroy(6, BridgeStation::Pilot);

    ship.undo_damage(ShipSystem::Bridge, 5);
    assert!(!ship.station_working(BridgeStation::Pilot));
    ship.undo_damage(ShipSystem::Bridge, 3);
    assert!(ship.station_working(BridgeStation::Pilot));
  }

  /// Powering a system down frees its draw, and the engineer is told what is
  /// left. Bringing it back takes a round but no check.
  #[test]
  fn an_engineer_can_power_a_system_down() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate {
      name: "Thresher".to_string(),
      displacement: 200,
      power: 175,
      maneuver: 6,
      sensors: crate::ship::Sensors::Military,
      weapons: vec![crate::ship::Weapon::single(
        crate::ship::WeaponType::Particle,
        crate::ship::WeaponMount::Barbette,
      )],
      ..ShipDesignTemplate::default()
    });
    entities.add_ship("Thresher".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    {
      let ship = entities.ships.get_mut("Thresher").unwrap();
      let mut crew = Crew::new();
      crew.set_skill(Skills::EngineeringPower, 2);
      ship.set_crew(crew);
    }

    let order = |entities: &mut Entities, online: bool, seed: u64| {
      let mut rng = SmallRng::seed_from_u64(seed);
      entities.engineer_actions(
        &[(
          "Thresher".to_string(),
          vec![ShipAction::SetPower {
            system: PowerSystem::Weapon(0),
            online,
            engineer: 0,
          }],
        )],
        &BoostMap::default(),
        &mut rng,
      )
    };

    let before = entities.ships.get("Thresher").unwrap().max_acceleration();
    let effects = order(&mut entities, false, 4);
    {
      let ship = entities.ships.get("Thresher").unwrap();
      assert!(!ship.is_online(PowerSystem::Weapon(0)), "{effects:?}");
      assert!(ship.max_acceleration() > before, "the drive gets the barbette's share");
    }
    assert!(format!("{effects:?}").contains("Power spare"), "{effects:?}");

    entities.ships.get_mut("Thresher").unwrap().reset_temporary_bonuses();
    order(&mut entities, true, 4);
    assert!(entities.ships.get("Thresher").unwrap().is_online(PowerSystem::Weapon(0)));
  }

  /// House rule: an overload holds for the Effect of the check in rounds, so
  /// a good roll is worth more than a scraped one.
  #[test]
  fn an_overload_holds_for_its_effect_in_rounds() {
    let mut entities = bridge_board();
    {
      let ship = entities.ships.get_mut("Dragon").unwrap();
      let mut crew = Crew::new();
      crew.set_skill(Skills::EngineeringManeuver, 4);
      ship.set_crew(crew);
    }

    // Every die a 6: 12 + 4 against 10 is an Effect of 6, so seven rounds.
    let mut rng = StepRng::new(5, 0);
    let effects = entities.engineer_actions(
      &[("Dragon".to_string(), vec![ShipAction::OverloadDrive { engineer: 0 }])],
      &BoostMap::default(),
      &mut rng,
    );
    assert!(format!("{effects:?}").contains("for 7 round(s)"), "{effects:?}");

    let ship = entities.ships.get_mut("Dragon").unwrap();
    assert_eq!(ship.get_temporary_maneuver(), 1);
    for remaining in (1..7).rev() {
      ship.reset_temporary_bonuses();
      assert_eq!(
        ship.temporary_maneuver_rounds(),
        remaining,
        "the overload should still be running"
      );
      assert_eq!(ship.get_temporary_maneuver(), 1);
    }

    // And the last round spends the last of it.
    ship.reset_temporary_bonuses();
    assert_eq!(ship.get_temporary_maneuver(), 0, "then it lapses");
  }

  /// Overloading again and again gets harder: a cumulative DM-2 each time,
  /// which the log names so the engineer can see the hole they are in.
  #[test]
  fn repeated_overloads_get_harder() {
    let mut entities = bridge_board();
    let mut rng = StepRng::new(5, 0);
    let mut overload = |entities: &mut Entities| {
      let effects = entities.engineer_actions(
        &[("Dragon".to_string(), vec![ShipAction::OverloadDrive { engineer: 0 }])],
        &BoostMap::default(),
        &mut rng,
      );
      entities.ships.get_mut("Dragon").unwrap().reset_temporary_bonuses();
      format!("{effects:?}")
    };

    let first = overload(&mut entities);
    assert!(!first.contains("repeated overloads"), "nothing to pay the first time: {first}");

    let second = overload(&mut entities);
    assert!(second.contains("repeated overloads -2"), "{second}");

    let third = overload(&mut entities);
    assert!(third.contains("repeated overloads -4"), "{third}");
  }

  /// Two operators are two people: one can jam while the other locks, in the
  /// same round. One operator still gets one action.
  #[test]
  fn every_operator_gets_an_action() {
    let mut entities = bridge_board();
    {
      let ship = entities.ships.get_mut("Dragon").unwrap();
      let mut crew = Crew::new();
      crew.add_sensor_operator(3);
      crew.add_sensor_operator(2);
      ship.set_crew(crew);
      ship.contacts = vec!["Quarry".to_string()];
    }

    let mut rng = StepRng::new(5, 0);
    let effects = entities.sensor_actions(
      &[(
        "Dragon".to_string(),
        vec![
          ShipAction::SensorLock {
            target: "Quarry".to_string(),
            operator: 0,
          },
          ShipAction::JamComms {
            target: "Quarry".to_string(),
            operator: 1,
          },
        ],
      )],
      &BoostMap::default(),
      &mut rng,
    );
    let text = format!("{effects:?}");
    assert!(text.contains("sensor lock"), "the first operator's action: {text}");
    assert!(text.contains("jam"), "and the second one's: {text}");

    // Both from the same operator is more than one pair of hands.
    let mut rng = StepRng::new(5, 0);
    let effects = entities.sensor_actions(
      &[(
        "Dragon".to_string(),
        vec![
          ShipAction::JamComms {
            target: "Quarry".to_string(),
            operator: 1,
          },
          ShipAction::JamComms {
            target: "Quarry".to_string(),
            operator: 1,
          },
        ],
      )],
      &BoostMap::default(),
      &mut rng,
    );
    assert_eq!(effects.len(), 1, "one operator, one action: {effects:?}");
  }

  /// And two engineers can take two jobs in a round.
  #[test]
  fn every_engineer_gets_a_job() {
    let mut entities = bridge_board();
    {
      let ship = entities.ships.get_mut("Dragon").unwrap();
      let mut crew = Crew::new();
      crew.add_engineer(crate::crew::Engineer {
        maneuver: 3,
        ..crate::crew::Engineer::default()
      });
      crew.add_engineer(crate::crew::Engineer {
        mechanic: 3,
        ..crate::crew::Engineer::default()
      });
      ship.set_crew(crew);
      ship.crit_level[ShipSystem::Maneuver as usize] = 1;
      ship.crit_level[ShipSystem::Sensors as usize] = 1;
    }

    let mut rng = StepRng::new(5, 0);
    let effects = entities.engineer_actions(
      &[(
        "Dragon".to_string(),
        vec![
          ShipAction::Repair {
            system: ShipSystem::Maneuver,
            engineer: 0,
          },
          ShipAction::Repair {
            system: ShipSystem::Sensors,
            engineer: 1,
          },
        ],
      )],
      &BoostMap::default(),
      &mut rng,
    );

    let ship = entities.ships.get("Dragon").unwrap();
    assert_eq!(ship.crit_level[ShipSystem::Maneuver as usize], 0, "{effects:?}");
    assert_eq!(ship.crit_level[ShipSystem::Sensors as usize], 0, "{effects:?}");
  }

  /// With two engineers aboard, the one given the job is the one who rolls --
  /// not the better of them.
  #[test]
  fn the_engineer_given_the_job_is_the_one_who_rolls() {
    let mut entities = bridge_board();
    {
      let ship = entities.ships.get_mut("Dragon").unwrap();
      let mut crew = Crew::new();
      crew.add_engineer(crate::crew::Engineer {
        mechanic: 4,
        ..crate::crew::Engineer::default()
      });
      crew.add_engineer(crate::crew::Engineer {
        mechanic: 1,
        ..crate::crew::Engineer::default()
      });
      ship.set_crew(crew);
      ship.crit_level[ShipSystem::Sensors as usize] = 1;
    }

    let mut rng = StepRng::new(0, 0);
    let effects = entities.engineer_actions(
      &[(
        "Dragon".to_string(),
        // The second engineer takes this one.
        vec![ShipAction::Repair {
          system: ShipSystem::Sensors,
          engineer: 1,
        }],
      )],
      &BoostMap::default(),
      &mut rng,
    );
    assert!(
      format!("{effects:?}").contains("mechanic +1"),
      "the engineer who takes the job should roll their own skill: {effects:?}"
    );
  }

  /// And an action names its operator, so that is whose skill it uses.
  #[test]
  fn the_operator_working_an_action_is_the_one_who_rolls() {
    let mut entities = bridge_board();
    {
      let ship = entities.ships.get_mut("Dragon").unwrap();
      let mut crew = Crew::new();
      crew.add_sensor_operator(4);
      crew.add_sensor_operator(0);
      ship.set_crew(crew);
      ship.contacts = vec!["Quarry".to_string()];
    }

    let lock = |entities: &mut Entities, operator: usize| {
      let mut rng = StepRng::new(2, 0);
      let effects = entities.sensor_actions(
        &[(
          "Dragon".to_string(),
          vec![ShipAction::SensorLock {
            target: "Quarry".to_string(),
            operator,
          }],
        )],
        &BoostMap::default(),
        &mut rng,
      );
      format!("{effects:?}")
    };

    // The green operator's 0 on top of the ship's sensor grade, not the
    // veteran's 4.
    let green = lock(&mut entities, 1);
    assert!(
      green.contains("DM +1"),
      "the operator working it should roll their own skill: {green}"
    );

    let veteran = lock(&mut entities, 0);
    assert!(veteran.contains("DM +5"), "and the veteran brings their own: {veteran}");
  }

  /// Weapons, sensors and the bridge are repaired with Mechanic, not
  /// Engineering.
  #[test]
  fn mechanic_repairs_sensors() {
    let mut entities = bridge_board();
    let mut crew = Crew::new();
    crew.set_skill(Skills::Mechanic, 3);
    crew.set_skill(Skills::EngineeringManeuver, 1);
    {
      let ship = entities.ships.get_mut("Dragon").unwrap();
      ship.set_crew(crew);
      ship.crit_level[ShipSystem::Sensors as usize] = 1;
    }

    let mut rng = StepRng::new(0, 0);
    let effects = entities.engineer_actions(
      &[(
        "Dragon".to_string(),
        vec![ShipAction::Repair {
          system: ShipSystem::Sensors,
          engineer: 0,
        }],
      )],
      &BoostMap::default(),
      &mut rng,
    );
    assert!(
      format!("{effects:?}").contains("roll 2 DM +2 (mechanic +3, damage -1)"),
      "{effects:?}"
    );
  }

  /// House rule: hull, armour, fuel, cargo and crew are not repaired in a
  /// fight. The attempt is refused without a roll and the critical stands.
  #[test]
  fn crew_fuel_cargo_and_armour_cannot_be_repaired() {
    for system in [ShipSystem::Crew, ShipSystem::Fuel, ShipSystem::Cargo, ShipSystem::Armor] {
      let mut entities = bridge_board();
      let mut crew = Crew::new();
      crew.set_skill(Skills::Mechanic, 3);
      crew.set_skill(Skills::EngineeringManeuver, 3);
      entities.ships.get_mut("Dragon").unwrap().set_crew(crew);
      entities.ships.get_mut("Dragon").unwrap().crit_level[system as usize] = 1;

      let mut rng = StepRng::new(u64::MAX, 0);
      let effects = entities.engineer_actions(
        &[("Dragon".to_string(), vec![ShipAction::Repair { system, engineer: 0 }])],
        &BoostMap::default(),
        &mut rng,
      );
      assert!(format!("{effects:?}").contains("cannot repair"), "{system:?}: {effects:?}");
      assert_eq!(
        entities.ships["Dragon"].crit_level[system as usize], 1,
        "{system:?} stays damaged"
      );
    }
  }

  /// A ship that jumps out is recorded as departed, with whether it got away
  /// (a successful jump) or misjumped, so an escape can be told from a ship
  /// destroyed. Whatever the dice, the record matches the roll's message.
  #[test_log::test(tokio::test)]
  async fn a_jump_is_recorded_as_a_departure() {
    use crate::software::SoftwareKind;
    config_test_ship_templates().await;
    for seed in 0..30 {
      let name = "./tests/scenarios/jump.json";
      let bytes = fs::read(name).expect("the jump lesson's scenario");
      let mut entities =
        Entities::parse_bytes_with_ship_templates(&bytes, name, get_ship_templates_snapshot()).unwrap();
      {
        let killer = entities.ships.get_mut("Killer").unwrap();
        killer.enable_jump();
        // Room for Jump Control, as the lesson has the player make.
        killer.set_software_running(
          Software {
            kind: SoftwareKind::FireControl,
            level: 2,
          },
          false,
        );
        killer.set_software_running(
          Software {
            kind: SoftwareKind::JumpControl,
            level: 2,
          },
          true,
        );
      }
      let mut rng = SmallRng::seed_from_u64(seed);
      let effects = entities.engineer_actions(
        &[("Killer".to_string(), vec![ShipAction::Jump { engineer: 0 }])],
        &BoostMap::default(),
        &mut rng,
      );
      let said = format!("{effects:?}");
      assert!(!entities.ships.contains_key("Killer"), "Killer should have left: {said}");
      assert_eq!(entities.departed.len(), 1, "{said}");
      let departure = &entities.departed[0];
      assert_eq!(departure.name, "Killer");
      assert_eq!(departure.team, Some(crate::ship::Team::Blue));
      assert_eq!(departure.safe, said.contains("jumps successfully"), "{said}");
      // It goes to the browser, and a copy of the game keeps it.
      assert!(serde_json::to_string(&entities).unwrap().contains("\"departed\""));
      assert_eq!(entities.deep_copy().unwrap().departed, entities.departed);
    }
  }

  /// An ion hit takes its Power in the next full round and no other, so it
  /// stops a jump only then.
  #[tokio::test]
  async fn an_ion_hit_stops_a_jump_in_the_next_round_only() {
    use crate::software::SoftwareKind;
    config_test_ship_templates().await;
    let name = "./tests/scenarios/jump.json";
    let bytes = fs::read(name).expect("the jump lesson's scenario");
    let mut entities = Entities::parse_bytes_with_ship_templates(&bytes, name, get_ship_templates_snapshot()).unwrap();
    let killer = entities.ships.get_mut("Killer").unwrap();
    killer.enable_jump();
    killer.set_software_running(Software::new(SoftwareKind::FireControl, 2), false);
    killer.set_software_running(Software::new(SoftwareKind::JumpControl, 2), true);
    // The hit lands as the round is fought, before anything moves.
    let thrust = |entities: &Entities| entities.ships["Killer"].max_acceleration();
    let mut rng = SmallRng::seed_from_u64(3);
    let mut jump = |entities: &mut Entities| {
      entities.actions = vec![("Killer".to_string(), vec![ShipAction::Jump { engineer: 0 }])];
      entities.play_round(&mut rng, false);
      entities.ships.contains_key("Killer")
    };
    let hit = |entities: &mut Entities| entities.ships.get_mut("Killer").unwrap().apply_ion_damage(100_000, 1);

    let mut hit_this_round = entities.clone();
    let full = thrust(&entities);
    hit(&mut hit_this_round);
    assert_eq!(thrust(&hit_this_round), full, "she still flies");
    assert!(!jump(&mut hit_this_round), "the round of the hit is not affected");

    hit(&mut entities);
    entities.play_round(&mut SmallRng::seed_from_u64(3), false);
    assert!(thrust(&entities) < full, "no Power for the drive as the next round starts");
    assert!(jump(&mut entities), "the whole of the next is");
    assert!(!jump(&mut entities), "and then her Power is back");
  }

  /// A carrier that jumps takes the craft in her berths with her, and they
  /// count as departed with her.
  #[tokio::test]
  async fn a_carrier_that_jumps_takes_her_craft() {
    use crate::software::SoftwareKind;
    config_test_ship_templates().await;
    let name = "./tests/scenarios/jump.json";
    let bytes = fs::read(name).expect("the jump lesson's scenario");
    let mut entities = Entities::parse_bytes_with_ship_templates(&bytes, name, get_ship_templates_snapshot()).unwrap();
    let fighter = get_ship_template("Light Fighter").unwrap();
    {
      let killer = entities.ships.get_mut("Killer").unwrap();
      killer.enable_jump();
      killer.set_software_running(
        Software {
          kind: SoftwareKind::FireControl,
          level: 2,
        },
        false,
      );
      killer.set_software_running(
        Software {
          kind: SoftwareKind::JumpControl,
          level: 2,
        },
        true,
      );
      killer.embark(Ship::new("Flea".to_string(), Vec3::zero(), Vec3::zero(), &fighter, None, None));
    }
    let mut rng = SmallRng::seed_from_u64(3);
    entities.engineer_actions(
      &[("Killer".to_string(), vec![ShipAction::Jump { engineer: 0 }])],
      &BoostMap::default(),
      &mut rng,
    );
    assert!(!entities.ships.contains_key("Killer"));
    assert!(!entities.ships.contains_key("Flea"), "she was never on the plot");
    let names: Vec<&str> = entities.departed.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, vec!["Killer", "Flea"]);
    assert_eq!(
      entities.departed[1].team,
      Some(crate::ship::Team::Blue),
      "she took the carrier's team"
    );
    assert_eq!(entities.departed[0].safe, entities.departed[1].safe);
    let jumped: Vec<&str> = entities.jumped.iter().map(Entity::get_name).collect();
    assert_eq!(jumped, vec!["Killer"], "kept for the round summary");
  }

  /// A carrier destroyed takes the craft in her berths with her, each with a
  /// line of its own.
  #[tokio::test]
  async fn a_carrier_lost_is_her_crafts_loss() {
    config_test_ship_templates().await;
    let mut entities = Entities::new();
    let wind = get_ship_template("Strike Carrier - Wind").unwrap();
    let fighter = get_ship_template("Light Fighter").unwrap();
    entities.add_ship("Sirocco".to_string(), Vec3::zero(), Vec3::zero(), &wind, None, None);
    {
      let carrier = entities.ships.get_mut("Sirocco").unwrap();
      for n in 1..=3 {
        carrier.embark(Ship::new(format!("Gale {n}"), Vec3::zero(), Vec3::zero(), &fighter, None, None));
      }
      carrier.current_hull = 0;
    }
    let snapshot = entities.ship_deep_copy();
    let mut rng = SmallRng::seed_from_u64(1);
    let effects = entities.update_all(&snapshot, &BoostMap::default(), &mut rng);
    assert!(entities.ships.is_empty());
    let lines: Vec<String> = effects.iter().map(EffectMsg::rendered).collect();
    assert!(lines.iter().any(|l| l == "Sirocco destroyed."), "{lines:?}");
    for n in 1..=3 {
      assert!(
        lines
          .iter()
          .any(|l| l == &format!("Gale {n} destroyed in her berth aboard Sirocco.")),
        "{lines:?}"
      );
    }
  }

  /// A scenario file lists craft that start aboard at the top level with
  /// `aboard`; they are in their carrier's berths once read, and written
  /// back out the same way.
  #[tokio::test]
  async fn a_scenario_round_trips_its_embarked_craft() {
    config_test_ship_templates().await;
    let bytes = fs::read("./tests/scenarios/carrier-fleet.json").unwrap();
    let entities =
      Entities::parse_bytes_with_ship_templates(&bytes, "Keelhaven", get_ship_templates_snapshot()).unwrap();
    let aboard = |entities: &Entities, carrier: &str| -> Vec<String> {
      let mut names: Vec<String> = entities.ships[carrier]
        .embarked
        .iter()
        .map(|c| c.get_name().to_string())
        .collect();
      names.sort();
      names
    };
    assert_eq!(aboard(&entities, "Sirocco").len(), 80);
    assert_eq!(aboard(&entities, "Keelhaven Bastion").len(), 30);

    let written = entities.to_scenario_file_json().unwrap();
    let file: serde_json::Value = serde_json::from_slice(&written).unwrap();
    let ships = file["ships"].as_array().unwrap();
    assert_eq!(ships.len(), 196, "every ship at the top level");
    assert_eq!(ships.iter().filter(|s| s["aboard"] == "Sirocco").count(), 80);
    assert_eq!(ships.iter().filter(|s| s["aboard"] == "Keelhaven Bastion").count(), 30);
    assert!(ships.iter().all(|s| s.get("embarked").is_none()), "nothing nested");
    assert!(ships.iter().all(|s| s.get("flight_deck").is_none()));

    let again =
      Entities::parse_bytes_with_ship_templates(&written, "Keelhaven", get_ship_templates_snapshot()).unwrap();
    assert_eq!(again.ships.len(), entities.ships.len());
    for carrier in ["Sirocco", "Keelhaven Bastion"] {
      assert_eq!(aboard(&again, carrier), aboard(&entities, carrier));
      let craft = &again.ships[carrier].embarked[0];
      assert!(craft.squadron.is_some());
      assert_eq!(craft.carrier.as_deref(), Some(carrier));
    }

    // Nested `embarked` is read too, as a game copy carries it, and the
    // wire names the carrier's deck.
    let wire = serde_json::to_string(&entities).unwrap();
    let nested: Entities =
      with_ship_templates_for_deserialization(get_ship_templates_snapshot(), || serde_json::from_str(&wire)).unwrap();
    assert_eq!(aboard(&nested, "Sirocco").len(), 80);
    let wire: serde_json::Value = serde_json::from_str(&wire).unwrap();
    let sirocco = wire["ships"]
      .as_array()
      .unwrap()
      .iter()
      .find(|s| s["name"] == "Sirocco")
      .unwrap();
    assert_eq!(sirocco["flight_deck"]["launch_per_round"], 10);
    assert_eq!(sirocco["flight_deck"]["recover_per_round"], 10);
    assert_eq!(sirocco["flight_deck"]["berths_free"], 0);
    assert_eq!(sirocco["embarked"].as_array().unwrap().len(), 80);
  }

  /// A craft aboard a ship the scenario does not have, or one with no
  /// berth, is a broken file.
  #[tokio::test]
  async fn a_craft_aboard_nothing_is_refused() {
    config_test_ship_templates().await;
    let scenario = |carrier: &str, design: &str| {
      format!(
        r#"{{"ships": [
          {{"name": "Host", "position": [0,0,0], "velocity": [0,0,0], "plan": [[[0,0,0],0]], "design": "{design}"}},
          {{"name": "Flea", "position": [0,0,0], "velocity": [0,0,0], "plan": [[[0,0,0],0]], "design": "Light Fighter", "aboard": "{carrier}"}}
        ]}}"#
      )
    };
    let load =
      |json: String| Entities::parse_bytes_with_ship_templates(json.as_bytes(), "t", get_ship_templates_snapshot());
    let missing = load(scenario("Nobody", "Strike Carrier - Wind"))
      .err()
      .map_or_default(|e| e.to_string());
    assert!(missing.contains("Flea is aboard Nobody"), "{missing}");
    let no_berth = load(scenario("Host", "Buccaneer")).err().map_or_default(|e| e.to_string());
    assert!(no_berth.contains("no docking space or hangar"), "{no_berth}");
    let fine = load(scenario("Host", "Strike Carrier - Wind")).unwrap();
    assert_eq!(fine.ships.len(), 1);
    assert_eq!(fine.ships["Host"].embarked.len(), 1);
  }

  /// A ship held in reserve is out of play until released: not among the
  /// ships, but on the wire, in the sides the AI is offered, and in a saved
  /// file, and back where she was put when the referee lets her go.
  #[tokio::test]
  async fn a_reserve_waits_offstage_until_released() {
    config_test_ship_templates().await;
    let json = r#"{"ships": [
      {"name": "Hunter", "position": [0,0,0], "velocity": [0,0,0], "plan": [[[0,0,0],0]], "design": "Buccaneer", "team": "Red"},
      {"name": "Lurker", "position": [5e7,0,0], "velocity": [1000,0,0], "plan": [[[0,0,0],0]], "design": "Buccaneer", "team": "Blue", "reserve": true}
    ]}"#;
    let mut entities =
      Entities::parse_bytes_with_ship_templates(json.as_bytes(), "t", get_ship_templates_snapshot()).unwrap();
    assert_eq!(entities.ships.len(), 1);
    assert!(entities.is_reserve("Lurker"));
    assert!(entities.reserves[0].current_hull > 0, "set up as any ship is");
    assert!(entities
      .sides()
      .iter()
      .any(|side| side.ships.iter().any(|ship| ship.name == "Lurker")));

    let wire: serde_json::Value = serde_json::to_value(&entities).unwrap();
    assert_eq!(wire["reserves"][0]["name"], "Lurker");
    assert_eq!(wire["reserves"][0]["reserve"], true);
    let file: serde_json::Value = serde_json::from_slice(&entities.to_scenario_file_json().unwrap()).unwrap();
    let saved = file["ships"].as_array().unwrap();
    assert!(saved.iter().any(|ship| ship["name"] == "Lurker" && ship["reserve"] == true));
    assert_eq!(entities.deep_copy().unwrap().reserves.len(), 1, "a reset brings her back");

    entities.release_reserve("Lurker").unwrap();
    assert!(entities.reserves.is_empty(), "{:?}", entities.reserves);
    let lurker = &entities.ships["Lurker"];
    assert!(!lurker.reserve);
    assert_eq!(lurker.get_position(), Vec3::new(5e7, 0.0, 0.0));
    assert_eq!(lurker.get_velocity(), Vec3::new(1000.0, 0.0, 0.0));
    assert!(entities.release_reserve("Lurker").is_err(), "released once only");
  }

  /// A reserve starts in space, and her name is hers alone.
  #[tokio::test]
  async fn a_reserve_aboard_or_doubled_is_refused() {
    config_test_ship_templates().await;
    let load = |json: &str| {
      Entities::parse_bytes_with_ship_templates(json.as_bytes(), "t", get_ship_templates_snapshot())
        .err()
        .map_or_default(|e| e.to_string())
    };
    let aboard = load(
      r#"{"ships": [
        {"name": "Host", "position": [0,0,0], "velocity": [0,0,0], "plan": [[[0,0,0],0]], "design": "Strike Carrier - Wind"},
        {"name": "Flea", "position": [0,0,0], "velocity": [0,0,0], "plan": [[[0,0,0],0]], "design": "Light Fighter", "aboard": "Host", "reserve": true}
      ]}"#,
    );
    assert!(aboard.contains("held in reserve and aboard"), "{aboard}");
    let doubled = load(
      r#"{"ships": [
        {"name": "Twin", "position": [0,0,0], "velocity": [0,0,0], "plan": [[[0,0,0],0]], "design": "Buccaneer"},
        {"name": "Twin", "position": [0,0,0], "velocity": [0,0,0], "plan": [[[0,0,0],0]], "design": "Buccaneer", "reserve": true}
      ]}"#,
    );
    assert!(doubled.contains("both in play and held in reserve"), "{doubled}");
  }

  /// Sending a reserve aboard a carrier ends her time in reserve, and a carrier
  /// that can't take her leaves her there as she was.
  #[tokio::test]
  async fn a_reserve_goes_aboard_only_a_carrier_that_takes_her() {
    config_test_ship_templates().await;
    let json = r#"{"ships": [
      {"name": "Host", "position": [0,0,0], "velocity": [0,0,0], "plan": [[[0,0,0],0]], "design": "Strike Carrier - Wind"},
      {"name": "Merchant", "position": [0,0,0], "velocity": [0,0,0], "plan": [[[0,0,0],0]], "design": "Buccaneer"},
      {"name": "Flea", "position": [5e7,0,0], "velocity": [0,0,0], "plan": [[[0,0,0],0]], "design": "Light Fighter", "reserve": true}
    ]}"#;
    let designs = get_ship_templates_snapshot();
    let mut entities = Entities::parse_bytes_with_ship_templates(json.as_bytes(), "t", designs.clone()).unwrap();
    let send_aboard = |entities: &mut Entities, carrier: &str| {
      let request = serde_json::json!({
        "name": "Flea", "position": [0, 0, 0], "velocity": [0, 0, 0], "design": "Light Fighter", "aboard": carrier
      });
      entities.place_ship(serde_json::from_value(request).unwrap(), &designs["Light Fighter"])
    };

    let before = serde_json::to_value(&entities).unwrap();
    for carrier in ["Nobody", "Merchant", "Flea"] {
      assert!(send_aboard(&mut entities, carrier).is_err(), "{carrier}");
      assert_eq!(serde_json::to_value(&entities).unwrap(), before, "{carrier}");
    }

    send_aboard(&mut entities, "Host").unwrap();
    assert!(!entities.is_reserve("Flea"));
    assert!(!entities.ships.contains_key("Flea"));
    assert!(entities.ships["Host"].craft_aboard("Flea").is_some());
  }

  /// Holding a ship back takes her out of everyone's picture: no contact,
  /// no lock, no queued orders are left pointing at her.
  #[tokio::test]
  async fn holding_a_ship_in_reserve_forgets_her() {
    config_test_ship_templates().await;
    let mut entities = Entities::new();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship("Watcher".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.add_ship("Ghost".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    {
      let watcher = entities.ships.get_mut("Watcher").unwrap();
      watcher.contacts = vec!["Ghost".to_string()];
      watcher.sensor_locks = vec!["Ghost".to_string()];
    }
    entities.actions.push(("Ghost".to_string(), vec![]));

    entities.hold_in_reserve("Ghost").unwrap();
    assert!(entities.is_reserve("Ghost"));
    assert!(entities.reserves[0].reserve);
    let watcher = &entities.ships["Watcher"];
    assert!(watcher.contacts.is_empty(), "{:?}", watcher.contacts);
    assert!(watcher.sensor_locks.is_empty(), "{:?}", watcher.sensor_locks);
    assert!(entities.actions.is_empty(), "{:?}", entities.actions);
    assert!(entities.hold_in_reserve("Ghost").is_err(), "she is no longer in play");

    entities.rename("Ghost", "Spectre").unwrap();
    assert_eq!(entities.reserves[0].get_name(), "Spectre");
  }

  /// No astrogation, no jump -- and the engineer is told why.
  #[test]
  fn jump_needs_astrogation() {
    let mut entities = bridge_board();
    entities
      .ships
      .get_mut("Dragon")
      .unwrap()
      .disable_station(BridgeStation::Astrogation);

    let mut rng = StepRng::new(5, 0);
    let effects = entities.engineer_actions(
      &[("Dragon".to_string(), vec![ShipAction::Jump { engineer: 0 }])],
      &BoostMap::default(),
      &mut rng,
    );

    assert!(entities.ships.contains_key("Dragon"), "Dragon should still be here");
    assert!(format!("{effects:?}").contains("astrogation station is out"), "{effects:?}");
  }

  /// Sensor and fire actions are refused with a message when their station is
  /// out, and nothing else happens.
  #[test]
  fn sensor_and_fire_actions_need_their_stations() {
    let mut entities = bridge_board();
    {
      let ship = entities.ships.get_mut("Dragon").unwrap();
      ship.disable_station(BridgeStation::Sensors);
      ship.destroy_station(BridgeStation::FireControl);
    }
    let mut rng = StepRng::new(5, 0);

    let effects = entities.sensor_actions(
      &[(
        "Dragon".to_string(),
        vec![ShipAction::SensorLock {
          target: "Quarry".to_string(),
          operator: 0,
        }],
      )],
      &BoostMap::default(),
      &mut rng,
    );
    assert!(format!("{effects:?}").contains("sensors station is out"), "{effects:?}");
    assert!(
      entities.ships.get("Dragon").unwrap().sensor_locks.is_empty(),
      "Dragon should hold no locks"
    );

    let snapshot = entities.ship_deep_copy();
    let effects = entities.fire_actions(
      &[(
        "Dragon".to_string(),
        vec![ShipAction::FireAction {
          weapon_id: 0,
          target: "Quarry".to_string(),
          called_shot_system: None,
          firing_kind: None,
          salvo_size: None,
          warhead: None,
          fire_control_dm: 0,
          computer_fired: false,
        }],
      )],
      &[],
      &HashMap::new(),
      &snapshot,
      &BoostMap::default(),
      &mut rng,
    );
    assert_eq!(effects.len(), 1, "only the refusal: {effects:?}");
    assert!(format!("{effects:?}").contains("fire control station is out"), "{effects:?}");
  }

  /// A critically failed overload damages the drive the same way a hit does.
  /// It used to raise the drive's crit level and nothing else, so the log said
  /// "Drive damaged" while thrust stayed where it was.
  #[test]
  fn critically_failed_overload_damages_the_drive() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate {
      name: "Dragon".to_string(),
      hull: 120,
      maneuver: 4,
      ..ShipDesignTemplate::default()
    });
    entities.add_ship("Dragon".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);

    // Every die a 1: a check of 2, a critical failure against 10.
    let mut rng = StepRng::new(0, 0);
    let effects = entities.engineer_actions(
      &[("Dragon".to_string(), vec![ShipAction::OverloadDrive { engineer: 0 }])],
      &BoostMap::default(),
      &mut rng,
    );

    let ship = entities.ships.get("Dragon").unwrap();
    assert_eq!(ship.crit_level[ShipSystem::Maneuver as usize], 1);
    assert_eq!(ship.current_maneuver, 3, "a level 1 drive crit costs a point of thrust");
    assert!(
      effects.iter().any(|effect| matches!(
        effect,
        EffectMsg::Message { category: MessageCategory::Critical, content, .. } if content.contains("maneuver critical hit")
      )),
      "the crit should be reported like any other: {effects:?}"
    );
  }

  /// A squadron knows its own formation. Team-mates never have to find each
  /// other, even when both are stealthed and running silent.
  #[test]
  fn teammates_always_detect_each_other() {
    use crate::ship::{Stealth, Team};
    let mut entities = Entities::default();
    let hidden = Arc::new(ShipDesignTemplate {
      stealth: Some(Stealth::Advanced),
      ..ShipDesignTemplate::default()
    });
    for name in ["Flayer", "Thrasher"] {
      entities.add_ship(name.to_string(), Vec3::zero(), Vec3::zero(), &hidden, None, None);
    }
    // Both stealthed, so neither is seeded as a contact for the other.
    assert!(!holds_contact(&entities, "Flayer", "Thrasher"), "not seeded");

    for name in ["Flayer", "Thrasher"] {
      entities.ships.get_mut(name).unwrap().team = Some(Team::Green);
      entities.ships.get_mut(name).unwrap().set_emissions(Some(false), Some(false));
    }

    assert!(
      entities.has_contact("Flayer", "Thrasher"),
      "team-mates know where each other are"
    );
    assert!(entities.has_contact("Thrasher", "Flayer"));
  }

  /// Being on a team says nothing about ships that are not on it.
  #[test]
  fn a_team_does_not_reveal_outsiders() {
    use crate::ship::{Stealth, Team};
    let mut entities = Entities::default();
    let hidden = Arc::new(ShipDesignTemplate {
      stealth: Some(Stealth::Advanced),
      ..ShipDesignTemplate::default()
    });
    for name in ["Flayer", "Thrasher", "Stranger"] {
      entities.add_ship(name.to_string(), Vec3::zero(), Vec3::zero(), &hidden, None, None);
    }
    for name in ["Flayer", "Thrasher"] {
      entities.ships.get_mut(name).unwrap().team = Some(Team::Green);
    }
    entities.ships.get_mut("Stranger").unwrap().team = Some(Team::Red);

    assert!(entities.has_contact("Flayer", "Thrasher"));
    assert!(!entities.has_contact("Flayer", "Stranger"), "the other side is still hidden");
    assert!(!entities.has_contact("Stranger", "Flayer"));
  }

  /// Jamming stops communication, and a hand-off is communication. Jamming the
  /// picket cuts the whole squadron off from what it can see.
  #[test]
  fn jamming_the_host_breaks_the_handoff() {
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    entities.ships.get_mut("Picket").unwrap().comms_jammed = true;

    entities.sensor_handoff_pass();

    assert!(!holds_contact(&entities, "Mate", "Bogey"), "a jammed picket cannot share");
  }

  /// Jamming one recipient cuts off that ship alone, not the rest of the team.
  #[test]
  fn jamming_a_recipient_cuts_off_only_that_ship() {
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    // A second quiet team-mate, not jammed.
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship(
      "Wingman".to_string(),
      Vec3::new(1.5e6, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    {
      let wingman = entities.ships.get_mut("Wingman").unwrap();
      wingman.team = Some(crate::ship::Team::Red);
    }
    // add_ship re-seeds every ship's contacts, so blind the two quiet ships
    // again afterwards: the point of the test is what the hand-off gives them.
    for quiet in ["Mate", "Wingman"] {
      entities.ships.get_mut(quiet).unwrap().contacts.clear();
    }
    entities.ships.get_mut("Mate").unwrap().comms_jammed = true;

    entities.sensor_handoff_pass();

    assert!(!holds_contact(&entities, "Mate", "Bogey"), "the jammed ship receives nothing");
    assert!(holds_contact(&entities, "Wingman", "Bogey"), "its team-mate is unaffected");
  }

  /// A jam lasts the round it was made in and no longer.
  #[test]
  fn comms_jamming_is_cleared_at_the_end_of_the_round() {
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    entities.ships.get_mut("Picket").unwrap().comms_jammed = true;

    entities.clear_comms_jamming();

    assert!(!entities.ships.get("Picket").unwrap().comms_jammed);
  }

  /// A contact once shared belongs to the receiver outright. Losing the picket,
  /// or being jammed afterwards, does not take it back.
  #[test]
  fn shared_contacts_survive_losing_the_link() {
    let mut entities = handoff_pair(Some(crate::ship::Team::Red), Some(crate::ship::Team::Red));
    entities.sensor_handoff_pass();
    assert!(holds_contact(&entities, "Mate", "Bogey"), "shared in the first place");

    // The picket is destroyed and its references pruned.
    entities.ships.remove("Picket");
    entities.prune_ship_references();

    assert!(
      holds_contact(&entities, "Mate", "Bogey"),
      "an inherited contact is the receiver's own; it does not depend on the host"
    );
  }

  /// Sharing means broadcasting: hand-off forces transmitting on and holds it
  /// there, so a ship cannot pass contacts while running silent.
  #[test]
  fn handoff_forces_transmitting() {
    let design = Arc::new(ShipDesignTemplate::default());
    let mut ship = Ship::new("Picket".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    assert!(!ship.transmitting, "ships start silent");

    ship.set_handoff_sensors(true);
    assert!(ship.transmitting, "turning hand-off on lights the ship up");

    // And it cannot be switched back off underneath the hand-off.
    ship.set_emissions(None, Some(false));
    assert!(ship.transmitting, "transmitting is held on while hand-off is on");

    // Turning hand-off off releases it, but does not go quiet on its own.
    ship.set_handoff_sensors(false);
    assert!(ship.transmitting, "releasing the hold should not surprise the crew");
    ship.set_emissions(None, Some(false));
    assert!(!ship.transmitting, "now it can go quiet");
  }

  /// A stealthed ship that shoots from concealment can be found.
  ///
  /// Before the two High Guard tables were unified, firing only counted when
  /// reacquiring a ship whose contact had already been lost, so a stealth hull
  /// could run dark and fire every round at a target it already held with the
  /// hunter having no chance whatsoever -- not merely a poor one, but a DM low
  /// enough that the best possible roll could not reach 8. Firing now counts
  /// towards acquisition too, and stacks with the rest.
  #[test]
  fn firing_from_concealment_can_be_detected() {
    let quiet = {
      let entities = detection_pair(Some(crate::ship::Stealth::Advanced), 1.0e6);
      let target = entities.ships.get("Quarry").unwrap().clone();
      entities.detection_dm("Seeker", "Quarry", &target, &HashSet::new())
    };

    let firing = {
      let entities = detection_pair(Some(crate::ship::Stealth::Advanced), 1.0e6);
      let target = entities.ships.get("Quarry").unwrap().clone();
      let fired: HashSet<String> = ["Quarry".to_string()].into_iter().collect();
      entities.detection_dm("Seeker", "Quarry", &target, &fired)
    };

    assert_eq!(
      firing,
      quiet + 2,
      "firing is worth DM+2 towards acquisition, not just reacquisition"
    );
  }

  /// The emission rows stack: doing two loud things is worse than one.
  #[test]
  fn emission_rows_stack() {
    let entities = detection_pair(Some(crate::ship::Stealth::Basic), 1.0e6);
    let fired: HashSet<String> = ["Quarry".to_string()].into_iter().collect();

    let dark_quiet = {
      let mut t = entities.ships.get("Quarry").unwrap().clone();
      t.set_emissions(Some(false), None);
      entities.detection_dm("Seeker", "Quarry", &t, &HashSet::new())
    };
    let dark_firing = {
      let mut t = entities.ships.get("Quarry").unwrap().clone();
      t.set_emissions(Some(false), None);
      entities.detection_dm("Seeker", "Quarry", &t, &fired)
    };
    let lit_firing = {
      let t = entities.ships.get("Quarry").unwrap().clone();
      entities.detection_dm("Seeker", "Quarry", &t, &fired)
    };

    assert_eq!(dark_firing, dark_quiet + 2, "firing alone is +2");
    assert_eq!(lit_firing, dark_firing + 2, "active sensors stack on top of firing");
    assert_eq!(lit_firing, dark_quiet + 4, "both together are +4, not +2");
  }

  /// Beyond Distant everything is an undifferentiated blip, so contact cannot
  /// be held at all (High Guard p. 76, and decision E of the design).
  #[test]
  fn contact_is_lost_beyond_distant() {
    // Start in contact at Short range, then open the range past the 50,000 km
    // edge of Distant.
    let mut entities = detection_pair(None, 1.0e6);
    assert!(holds_contact(&entities, "Seeker", "Quarry"), "seeded at load");

    let snapshot = entities.ship_deep_copy();
    entities
      .ships
      .get_mut("Quarry")
      .unwrap()
      .set_position(Vec3::new(6.0e7, 0.0, 0.0));

    let mut rng = SmallRng::seed_from_u64(1);
    let effects = entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);

    assert!(!holds_contact(&entities, "Seeker", "Quarry"), "too far to hold contact");
    assert!(
      effects
        .iter()
        .any(|e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains("lost sensor contact"))),
      "the loss should be reported"
    );
  }

  /// The reacquisition check fires only when the range opens, and only for a
  /// stealthed target. An ordinary hull is never lost this way.
  #[test]
  fn only_stealth_is_lost_when_the_range_opens() {
    // Start at Short (under 1,250 km) and end at Medium.
    let start = 1.0e6;
    let end = 5.0e6;

    for (stealth, should_keep) in [(None, true), (Some(crate::ship::Stealth::Advanced), false)] {
      let mut entities = detection_pair(stealth, start);
      // Give the seeker the contact either way, so the only variable is stealth.
      {
        let seeker = entities.ships.get_mut("Seeker").unwrap();
        if !seeker.contacts.iter().any(|n| n == "Quarry") {
          seeker.contacts.push("Quarry".to_string());
        }
      }
      let snapshot = entities.ship_deep_copy();
      // Now open the range to the next band.
      entities.ships.get_mut("Quarry").unwrap().set_position(Vec3::new(end, 0.0, 0.0));

      // A roll of 2 fails any check, so a stealthed target is certainly lost.
      let mut rng = StepRng::new(0, 0);
      entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);

      assert_eq!(
        holds_contact(&entities, "Seeker", "Quarry"),
        should_keep,
        "stealth={stealth:?} should {} contact when the range opens",
        if should_keep { "keep" } else { "lose" }
      );
    }
  }

  /// Closing the range is not a trigger: only an opening one is.
  #[test]
  fn closing_the_range_never_costs_contact() {
    let mut entities = detection_pair(Some(crate::ship::Stealth::Advanced), 5.0e6);
    {
      let seeker = entities.ships.get_mut("Seeker").unwrap();
      seeker.contacts.push("Quarry".to_string());
    }
    let snapshot = entities.ship_deep_copy();
    entities
      .ships
      .get_mut("Quarry")
      .unwrap()
      .set_position(Vec3::new(1.0e6, 0.0, 0.0));

    let mut rng = StepRng::new(0, 0);
    entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);

    assert!(
      holds_contact(&entities, "Seeker", "Quarry"),
      "closing the range should never trigger a reacquisition check"
    );
  }

  /// Losing contact takes the sensor lock with it: a lock cannot outlive the
  /// contact it was built on.
  #[test]
  fn losing_contact_drops_the_lock() {
    let mut entities = detection_pair(None, 1.0e6);
    {
      let seeker = entities.ships.get_mut("Seeker").unwrap();
      seeker.sensor_locks.push("Quarry".to_string());
    }
    let snapshot = entities.ship_deep_copy();
    entities
      .ships
      .get_mut("Quarry")
      .unwrap()
      .set_position(Vec3::new(6.0e7, 0.0, 0.0));
    let mut rng = SmallRng::seed_from_u64(1);
    entities.detection_pass(&snapshot, &HashSet::new(), &BoostMap::default(), &mut rng);

    let seeker = entities.ships.get("Seeker").unwrap();
    assert!(
      seeker.contacts.is_empty(),
      "nothing should have been detected: {:?}",
      seeker.contacts
    );
    assert!(seeker.sensor_locks.is_empty(), "the lock should go with the contact");
  }

  /// Going dark drops locks but keeps contacts, when the round runs. High
  /// Guard p. 77 keeps detection "maintained under most circumstances", while
  /// a lock is deliberate illumination that a quiet ship is not performing.
  #[test]
  fn going_dark_drops_locks_but_keeps_contacts() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    for name in ["Alpha", "Bravo"] {
      entities.add_ship(name.to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    }
    entities.establish_initial_contacts();
    entities.ships.get_mut("Alpha").unwrap().sensor_locks.push("Bravo".to_string());

    let at_stake = entities.ships.get_mut("Alpha").unwrap().set_emissions(Some(false), None);
    assert!(at_stake, "going dark with a lock held should say the lock is at stake");
    assert_eq!(
      entities.ships["Alpha"].sensor_locks,
      vec!["Bravo".to_string()],
      "the lock holds until the round runs"
    );

    let effects = entities.drop_locks_of_dark_ships();
    assert_eq!(effects.len(), 1, "one ship lost its locks: {effects:?}");
    let alpha = &entities.ships["Alpha"];
    assert!(!alpha.active_sensors);
    assert!(alpha.sensor_locks.is_empty(), "locks should not survive a round run dark");
    assert_eq!(alpha.contacts, vec!["Bravo".to_string()], "contacts should survive going dark");
  }

  /// Turning the sensors off and back on before the round runs costs nothing:
  /// the locks are only dropped from a ship still dark when it does.
  #[test]
  fn changing_your_mind_before_the_round_keeps_the_locks() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    for name in ["Alpha", "Bravo"] {
      entities.add_ship(name.to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    }
    entities.establish_initial_contacts();
    {
      let alpha = entities.ships.get_mut("Alpha").unwrap();
      alpha.sensor_locks.push("Bravo".to_string());
      alpha.set_emissions(Some(false), None);
      assert!(!alpha.set_emissions(Some(true), None), "coming back up puts nothing at stake");
    }

    assert_eq!(entities.drop_locks_of_dark_ships().len(), 0, "nothing to drop");
    assert_eq!(entities.ships["Alpha"].sensor_locks, vec!["Bravo".to_string()]);
  }

  /// Only going dark puts locks at stake; coming back up, or setting the state
  /// it already had, does not.
  #[test]
  fn only_going_dark_puts_locks_at_stake() {
    let design = Arc::new(ShipDesignTemplate::default());
    let mut ship = Ship::new("Alpha".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    ship.sensor_locks.push("Bravo".to_string());

    assert!(
      !ship.set_emissions(Some(true), None),
      "already-lit sensors put no locks at stake"
    );
    assert!(ship.set_emissions(Some(false), None), "going dark should");
    // Already dark: nothing new to report.
    assert!(!ship.set_emissions(Some(false), None));
    assert_eq!(ship.sensor_locks.len(), 1, "setting emissions never drops a lock itself");
  }

  /// A ship running dark cannot take a new lock, contact or no contact.
  #[test]
  fn a_dark_ship_cannot_sensor_lock() {
    let mut entities = Entities::default();
    let mut rng = StepRng::new(5, 0);
    entities
      .ships
      .insert("attacker".to_string(), create_test_ship_sensors("attacker", 2));
    entities
      .ships
      .insert("target".to_string(), create_test_ship_sensors("target", 2));
    entities.establish_initial_contacts();
    entities.ships.get_mut("attacker").unwrap().set_emissions(Some(false), None);

    let actions = vec![(
      "attacker".to_string(),
      vec![ShipAction::SensorLock {
        target: "target".to_string(),
        operator: 0,
      }],
    )];
    let effects = entities.sensor_actions(&actions, &BoostMap::default(), &mut rng);

    assert!(
      effects
        .iter()
        .any(|e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains("running dark"))),
      "expected a running-dark refusal, got {effects:?}"
    );
    assert!(
      entities.ships.get("attacker").unwrap().sensor_locks.is_empty(),
      "a dark ship should not acquire a lock"
    );
  }

  /// A loaded scenario opens with everyone aware of everyone, and the list is
  /// sorted so the wire payload does not inherit the ship map's ordering.
  #[test]
  fn initial_contacts_are_mutual_and_sorted() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    for name in ["Charlie", "Alpha", "Bravo"] {
      entities.add_ship(name.to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    }
    entities.establish_initial_contacts();

    for (name, ship) in &entities.ships {
      let contacts = &ship.contacts;
      let expected: Vec<String> = ["Alpha", "Bravo", "Charlie"]
        .iter()
        .filter(|other| *other != name)
        .map(ToString::to_string)
        .collect();
      assert_eq!(*contacts, expected, "{name} should detect the other two, in sorted order");
    }
  }

  /// Losing a ship must not leave everyone else tracking a name that is gone.
  #[test]
  fn pruning_drops_references_to_departed_ships() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    for name in ["Alpha", "Bravo"] {
      entities.add_ship(name.to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    }
    entities.ships.get_mut("Alpha").unwrap().sensor_locks.push("Bravo".to_string());

    entities.ships.remove("Bravo");
    entities.prune_ship_references();

    let alpha = entities.ships.get("Alpha").unwrap();
    assert!(alpha.contacts.is_empty(), "contact on a departed ship should be dropped");
    assert!(alpha.sensor_locks.is_empty(), "lock on a departed ship should be dropped");
  }

  /// Renaming used to leave watchers pointing at the old name, silently losing
  /// both the contact and the lock.
  #[test]
  fn renaming_a_ship_follows_contacts_and_locks() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    for name in ["Alpha", "Bravo"] {
      entities.add_ship(name.to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    }
    // This test is about the rename following references, so give it some.
    entities.establish_initial_contacts();
    entities.ships.get_mut("Alpha").unwrap().sensor_locks.push("Bravo".to_string());

    entities.rename("Bravo", "Zulu").expect("(test) rename should succeed");

    let alpha = entities.ships.get("Alpha").unwrap();
    assert_eq!(alpha.contacts, vec!["Zulu".to_string()], "contact should follow the rename");
    assert_eq!(alpha.sensor_locks, vec!["Zulu".to_string()], "lock should follow the rename");
  }

  /// Nothing can be done to a ship that is not detected.
  #[test]
  fn actions_against_an_undetected_ship_are_refused() {
    let mut entities = Entities::default();
    let mut rng = StepRng::new(5, 0);
    entities
      .ships
      .insert("attacker".to_string(), create_test_ship_sensors("attacker", 2));
    entities
      .ships
      .insert("target".to_string(), create_test_ship_sensors("target", 2));
    // Deliberately no contacts: the attacker cannot see the target at all.

    let boost_map = BoostMap::default();
    for (action, wording) in [
      (
        ShipAction::SensorLock {
          target: "target".to_string(),
          operator: 0,
        },
        "cannot lock onto",
      ),
      (
        ShipAction::JamComms {
          target: "target".to_string(),
          operator: 0,
        },
        "cannot jam",
      ),
    ] {
      let actions = vec![("attacker".to_string(), vec![action])];
      let effects = entities.sensor_actions(&actions, &boost_map, &mut rng);
      assert!(
        effects
          .iter()
          .any(|e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains(wording))),
        "expected a refusal containing {wording:?}, got {effects:?}"
      );
    }

    assert!(
      entities.ships.get("attacker").unwrap().sensor_locks.is_empty(),
      "no lock should have been established on an undetected ship"
    );
  }

  #[test_log::test(tokio::test)]
  async fn test_sensor_detection_modifiers() {
    // Designs used here: Free Trader/Far Trader/Light Fighter are TL12 with no
    // stealth, Buccaneer is TL15 with no stealth, Harrier is TL15 with Advanced
    // stealth (DM-6).
    let test_cases = [
      // (observer_design, target_design, skill(ignored), skill(ignored), expected_modifier)
      // Same TL, no stealth: nothing applies.
      ("Free Trader", "Far Trader", 0, 0, 0),
      // Observer is LOWER TL with a plain target: no bonus, and no penalty
      // either - the TL penalty is a stealth-only rule.
      ("Light Fighter", "Buccaneer", 3, 0, 0),
      // High Guard's own worked example: "A TL15 ship receives DM+3 to detect a
      // TL12 ship." This returned 0 before the TL bonus was split out.
      ("Harrier", "Free Trader", 2, 0, 3),
      // TL12 observer vs TL15 Advanced-stealth target: -6 grade, -3 for the
      // three TLs the target has on it.
      ("Free Trader", "Harrier", 0, 0, -9),
      // Same TL as the stealthed target, so only the grade applies.
      ("Buccaneer", "Harrier", 0, 0, -6),
    ];

    for (observer_design, target_design, observer_skill, target_skill, expected) in test_cases {
      let entities = setup_sensor_test_ships(
        "attacker",
        observer_skill,
        "target",
        target_skill,
        observer_design,
        target_design,
      )
      .await;

      let result = entities.sensor_detection_modifiers("attacker", "target");
      assert_eq!(
        result, expected,
        "Failed with observer_design={observer_design}, target_design={target_design}, expected={expected}",
      );
    }
  }

  #[tokio::test]
  async fn test_sensor_quality_modifiers() {
    let test_cases = [
      // (attack_design, attack_skill, expected_modifier)
      ("Free Trader", 0, -2),
      // Light Fighter carries Improved sensors per High Guard (p137); it was
      // Military in the older Core Rulebook stats, which scored 3 here.
      ("Light Fighter", 3, 4),
      ("Buccaneer", 0, 1),
      ("Harrier", 2, 4),
    ];

    for (attack_design, attack_skill, expected) in test_cases {
      let entities =
        setup_sensor_test_ships("test_ship", attack_skill, "ignore", 0, attack_design, "Free Trader").await;

      let result = entities.sensor_quality_modifiers("test_ship", 0);
      assert_eq!(
        result, expected,
        "Failed with attack_design={attack_design}, attack_skill={attack_skill}, expected={expected}",
      );
    }
  }

  #[test]
  #[should_panic(expected = "called `Option::unwrap()` on a `None` value")]
  fn test_sensor_quality_modifiers_invalid_ship() {
    let entities = Entities::new();
    entities.sensor_quality_modifiers("nonexistent_ship", 0);
  }

  #[test]
  #[should_panic(expected = "called `Option::unwrap()` on a `None` value")]
  fn test_sensor_detection_modifiers_invalid_ships() {
    let entities = Entities::new();
    entities.sensor_detection_modifiers("nonexistent_attacker", "nonexistent_target");
  }

  /// A moon read from a scenario file stays the same distance from its planet,
  /// though her name comes before the planet's.
  #[test]
  fn a_loaded_moon_keeps_up_with_its_planet() {
    let body = |name: &str, x: f64, mass: f64, primary: Option<&str>| {
      json!({"name": name, "position": [x, 0.0, 0.0], "velocity": [0.0, 0.0, 0.0], "color": "grey",
             "radius": 1.0e6, "mass": mass, "primary": primary})
    };
    let planets = [
      body("Aster", 1.504e11, 7.0e21, Some("Planet")),
      body("Planet", 1.5e11, 5.97e24, Some("Star")),
      body("Star", 0.0, 1.989e30, None),
    ];
    let mut entities: Entities =
      serde_json::from_value(json!({"ships": [], "missiles": [], "planets": planets})).unwrap();
    for _ in 0..5 {
      move_planets(&mut entities.planets);
      let apart = (entities.planets["Aster"].get_position() - entities.planets["Planet"].get_position()).magnitude();
      assert!((apart - 4.0e8).abs() < 1.0e5, "she is {apart} m from her planet");
    }
  }
}

/// A launch from one mount flies as one salvo and is resolved missile by
/// missile when it arrives.
#[cfg(test)]
mod salvo_tests {
  use super::*;
  use crate::crew::{Crew, Skills};
  use crate::ship::{Gun, ShipDesignTemplate, WeaponModifier, WeaponMount, WeaponType};
  use cgmath::Zero;
  use rand::rngs::mock::StepRng;
  use rand::rngs::SmallRng;
  use rand::SeedableRng;

  fn missile_rack() -> Weapon {
    Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 1)
  }

  /// Two ships close enough that anything launched arrives in the round it
  /// is launched, the target big enough to survive it, with no armour.
  fn duel() -> Entities {
    let design = Arc::new(ShipDesignTemplate {
      name: "Hulk".to_string(),
      displacement: 2000,
      hull: 100_000,
      armor: 0,
      ..ShipDesignTemplate::default()
    });
    let mut entities = Entities::default();
    entities.add_ship("Shooter".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.add_ship(
      "Target".to_string(),
      Vec3::new(100_000.0, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities
  }

  fn hull(entities: &Entities) -> u32 {
    entities.ships["Target"].get_current_hull_points()
  }

  fn lines(effects: &[EffectMsg]) -> Vec<String> {
    effects
      .iter()
      .filter(|e| matches!(e, EffectMsg::Message { .. }))
      .map(EffectMsg::rendered)
      .collect()
  }

  fn resolve(entities: &mut Entities, seed: u64) -> Vec<EffectMsg> {
    let snapshot = entities.ship_deep_copy();
    entities.update_all(&snapshot, &BoostMap::default(), &mut SmallRng::seed_from_u64(seed))
  }

  /// The duel at 20,000 km, with a salvo from the Shooter a round into its
  /// flight and the Shooter then gone from play.
  fn duel_without_the_launcher(target_vel: Vec3, count: u16) -> Entities {
    let mut entities = duel();
    entities.ships.get_mut("Shooter").unwrap().team = Some(Team::Blue);
    let target = entities.ships.get_mut("Target").unwrap();
    target.set_position(Vec3::new(2.0e7, 0.0, 0.0));
    target.set_velocity(target_vel);
    entities.launch_missile("Shooter", "Target", missile_rack(), count).unwrap();
    resolve(&mut entities, 0);
    assert_eq!(entities.missiles.len(), 1, "still in flight");
    entities.ships.remove("Shooter");
    entities
  }

  #[test]
  fn a_missile_hits_after_its_launcher_is_gone() {
    let mut entities = duel_without_the_launcher(Vec3::zero(), 12);
    let before = hull(&entities);
    let mut said = Vec::new();
    let mut summary = crate::payloads::RoundSummary::default();
    for seed in 1..10 {
      if entities.missiles.is_empty() {
        break;
      }
      // A game copies its state as it goes, so the copy has to know her too.
      entities = entities.deep_copy().unwrap();
      let snapshot = entities.ship_deep_copy();
      said = lines(&entities.update_all(&snapshot, &BoostMap::default(), &mut SmallRng::seed_from_u64(seed)));
      summary = crate::summary::round_summary(&snapshot, &entities);
    }
    assert!(entities.missiles.is_empty(), "it arrived");
    assert!(hull(&entities) < before, "and hit");
    assert!(said[0].starts_with("Shooter missile salvo (12) -> Target"), "{said:?}");
    assert!(entities.ships["Target"].taken["Shooter"].hits > 0);
    assert!(entities.ships["Target"].under_fire);

    assert_eq!(summary.damaged[0].by[0].name, "Shooter");
    assert_eq!(summary.damaged[0].by[0].team, Some(Team::Blue));
    assert_eq!(summary.fire.len(), 1);
    assert_eq!(summary.fire[0].team, Some(Team::Blue));
  }

  #[test]
  fn a_missile_burns_out_after_its_launcher_is_gone() {
    // Too fast to be caught before the propellant is spent.
    let mut entities = duel_without_the_launcher(Vec3::new(1.0e6, 0.0, 0.0), 1);
    let before = hull(&entities);
    let rounds = (1..20)
      .take_while(|seed| {
        resolve(&mut entities, *seed);
        !entities.missiles.is_empty()
      })
      .count();
    assert_eq!(rounds, 9, "gone in the round after its tenth burn");
    assert_eq!(hull(&entities), before);
  }

  #[test]
  fn a_missile_gets_no_help_from_a_launcher_that_is_gone() {
    let mut entities = duel();
    let shooter = entities.ships.get_mut("Shooter").unwrap();
    shooter.sensor_locks.push("Target".to_string());
    shooter.attack_dm = -3;
    entities.launch_missile("Shooter", "Target", missile_rack(), 1).unwrap();
    let mut without = entities.clone();
    without.ships.remove("Shooter");

    let dms = |entities: &mut Entities| {
      let effects = resolve(entities, 1);
      format!("{effects:?}")
    };
    let with = dms(&mut entities);
    assert!(with.contains("sensor lock") && with.contains("damage -3"), "{with}");
    let without = dms(&mut without);
    assert!(without.contains("smart"), "{without}");
    assert!(!without.contains("sensor lock") && !without.contains("damage -3"), "{without}");
  }

  #[test]
  fn a_salvo_is_one_entity() {
    let mut entities = duel();
    entities.launch_missile("Shooter", "Target", missile_rack(), 120).unwrap();
    assert_eq!(entities.missiles.len(), 1);
    assert_eq!(entities.missiles.values().next().unwrap().count, 120);
  }

  /// A missile fired from a turret that lists two beam lasers before its rack
  /// lands exactly as one from a turret with only the rack: the same rolls and
  /// damage, and the same report when point defence stops it.
  #[test]
  fn a_mixed_turrets_missile_lands_as_a_missile() {
    let rack = Gun::with_modifiers(WeaponType::Missile, vec![WeaponModifier::Accurate]);
    let beam = Gun::new(WeaponType::Beam);
    // The hull left and the lines reported once a turret of `guns` has fired
    // its missile and it has arrived.
    let fired = |guns: Vec<Gun>, point_defence: u32, seed: u64| {
      let mut entities = duel();
      let design = Arc::new(ShipDesignTemplate {
        weapons: vec![Weapon {
          guns,
          ..Weapon::single(WeaponType::Missile, WeaponMount::Turret)
        }],
        ..(*entities.ships["Shooter"].design).clone()
      });
      let mut crew = Crew::default();
      crew.add_gunnery(0);
      entities.add_ship("Shooter".to_string(), Vec3::zero(), Vec3::zero(), &design, Some(crew), None);
      entities.ships.get_mut("Shooter").unwrap().contacts.push("Target".to_string());
      let fire = ShipAction::FireAction {
        weapon_id: 0,
        target: "Target".to_string(),
        called_shot_system: None,
        firing_kind: Some(WeaponType::Missile),
        salvo_size: None,
        warhead: None,
        fire_control_dm: 0,
        computer_fired: false,
      };
      let snapshot = entities.ship_deep_copy();
      entities.fire_actions(
        &[("Shooter".to_string(), vec![fire])],
        &[],
        &HashMap::new(),
        &snapshot,
        &BoostMap::default(),
        &mut SmallRng::seed_from_u64(seed),
      );
      assert_eq!(entities.missiles.len(), 1, "one salvo in flight");
      entities.ships.get_mut("Target").unwrap().set_point_defense_pool(point_defence);
      let lines = lines(&resolve(&mut entities, seed));
      (hull(&entities), lines)
    };

    let mixed = || vec![beam.clone(), beam.clone(), rack.clone()];
    for seed in 0..20 {
      let (left, lines) = fired(mixed(), 0, seed);
      assert_eq!((left, lines.clone()), fired(vec![rack.clone()], 0, seed), "seed {seed}");
      assert!(
        lines.iter().any(|line| line.starts_with("Shooter missile -> Target")),
        "{lines:?}"
      );
    }
    let (left, lines) = fired(mixed(), 1, 0);
    assert_eq!(left, 100_000);
    assert_eq!(lines, vec!["1 missile destroyed by Target's point defence."]);
  }

  /// A missile launched in an earlier round says so when it hits, misses, is
  /// shot down or is jammed; one launched this round says nothing. The summary
  /// has its hits under the round it was launched in.
  #[test]
  fn an_earlier_rounds_missile_says_when_it_was_launched() {
    let late = |count: u16, rounds: i32| {
      let mut entities = duel();
      entities.launch_missile("Shooter", "Target", missile_rack(), count).unwrap();
      for missile in entities.missiles.values_mut() {
        missile.burns -= rounds;
      }
      entities
    };
    let mut outcomes = HashSet::new();
    for seed in 0..20 {
      let said = lines(&resolve(&mut late(1, 0), seed));
      assert!(!said.iter().any(|line| line.contains("launched")), "{said:?}");

      let mut entities = late(1, 1);
      let said = lines(&resolve(&mut entities, seed));
      assert!(said[0].starts_with("Shooter missile -> Target"), "{said:?}");
      assert!(said[0].ends_with(" It was launched last round."), "{said:?}");
      let hit = said[0].contains(": hit");
      outcomes.insert(hit);
      let taken = &entities.ships["Target"].taken["Shooter"];
      let hits = taken
        .missiles
        .iter()
        .map(|tally| (tally.rounds_ago, tally.hits))
        .collect::<Vec<_>>();
      assert_eq!(hits, if hit { vec![(1, 1)] } else { vec![] });
    }
    assert_eq!(outcomes.len(), 2, "both a hit and a miss were seen");

    let said = lines(&resolve(&mut late(12, 3), 0));
    assert!(said[0].ends_with(" They were launched 3 rounds ago."), "{said:?}");

    let mut entities = late(2, 1);
    entities.ships.get_mut("Target").unwrap().set_point_defense_pool(2);
    assert_eq!(
      lines(&resolve(&mut entities, 0)),
      vec!["2 missiles destroyed by Target's point defence. They were launched last round."]
    );

    let mut entities = late(1, 1);
    let name = entities.missiles.keys().next().unwrap().clone();
    let said = entities.jam_salvoes("Target", &[(name.clone(), 1)], 1, &mut SmallRng::seed_from_u64(0));
    assert_eq!(
      lines(&said),
      vec![format!(
        "Missile {name} destroyed by Target's jamming. It was launched last round."
      )]
    );
    let tally = &entities.ships["Target"].taken["Shooter"].missiles[0];
    assert_eq!((tally.rounds_ago, tally.jammed), (1, 1));
  }

  /// "Each one rolls to hit": a salvo of twelve does exactly what twelve
  /// lone missiles do, roll for roll.
  #[test]
  fn a_salvo_rolls_each_missile_like_lone_missiles() {
    for seed in 0..20 {
      let mut salvo = duel();
      salvo.launch_missile("Shooter", "Target", missile_rack(), 12).unwrap();
      let effects = resolve(&mut salvo, seed);

      let mut singles = duel();
      for _ in 0..12 {
        singles.launch_missile("Shooter", "Target", missile_rack(), 1).unwrap();
      }
      resolve(&mut singles, seed);

      assert_eq!(hull(&salvo), hull(&singles), "seed {seed}");
      assert!(salvo.missiles.is_empty(), "the salvo is spent on impact");

      // One line for the twelve, and its damage is the hull lost.
      let lines = lines(&effects);
      let summary: Vec<&String> = lines.iter().filter(|l| l.contains("missile salvo (12)")).collect();
      assert_eq!(summary.len(), 1, "seed {seed}: {lines:?}");
      let lost = 100_000 - hull(&salvo);
      if lost > 0 {
        assert!(summary[0].contains(&format!(", {lost} damage")), "{}", summary[0]);
      }
      assert!(summary[0].contains(" of 12 hit"), "{}", summary[0]);
      assert!(
        !lines.iter().any(|l| l.starts_with("Shooter missile -> ")),
        "no missile reports on its own: {lines:?}"
      );
    }
  }

  /// The duel with a small moon (20 km across, too light to pull) halfway
  /// between the two ships, Shooter carrying a beam laser and both on
  /// opposite sides.
  fn duel_round_a_moon() -> Entities {
    let mut entities = duel();
    entities
      .add_planet(
        "Moon".to_string(),
        Vec3::new(50_000.0, 0.0, 0.0),
        "grey".to_string(),
        None,
        10_000.0,
        1.0e12,
        vec![],
      )
      .unwrap();
    let design = entities.ships["Shooter"].design.clone();
    let laser = Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 1);
    entities.add_ship(
      "Shooter".to_string(),
      Vec3::zero(),
      Vec3::zero(),
      &design,
      None,
      Some(vec![laser]),
    );
    entities.ships.get_mut("Shooter").unwrap().team = Some(crate::ship::Team::Blue);
    entities.ships.get_mut("Target").unwrap().team = Some(crate::ship::Team::Red);
    entities
  }

  /// A missile whose flight runs into a moon hits the moon.
  #[test]
  fn a_moon_in_the_way_takes_the_missile() {
    let mut entities = duel_round_a_moon();
    entities.launch_missile("Shooter", "Target", missile_rack(), 6).unwrap();
    let lines = lines(&resolve(&mut entities, 3));
    assert_eq!(hull(&entities), 100_000, "nothing reached the Target: {lines:?}");
    assert!(entities.missiles.is_empty());
    assert!(
      lines
        .iter()
        .any(|line| line.contains("missile hit Moon and never reached Target")),
      "{lines:?}"
    );
  }

  /// Direct fire cannot pass through a moon, and the gunner is told why.
  #[test]
  fn a_moon_in_the_way_stops_direct_fire() {
    let mut entities = duel_round_a_moon();
    entities.ships.get_mut("Shooter").unwrap().contacts.push("Target".to_string());
    let snapshot = entities.ship_deep_copy();
    let fire = ShipAction::FireAction {
      weapon_id: 0,
      target: "Target".to_string(),
      called_shot_system: None,
      firing_kind: None,
      salvo_size: None,
      warhead: None,
      fire_control_dm: 0,
      computer_fired: false,
    };
    let effects = entities.fire_actions(
      &[("Shooter".to_string(), vec![fire])],
      &[],
      &HashMap::new(),
      &snapshot,
      &BoostMap::default(),
      &mut SmallRng::seed_from_u64(1),
    );
    let lines = lines(&effects);
    assert!(
      lines
        .iter()
        .any(|line| line == "Shooter cannot fire on Target: Moon is in the way."),
      "{lines:?}"
    );
    assert_eq!(hull(&entities), 100_000);
  }

  /// A moon between two ships breaks their contact, and none is found
  /// through it.
  #[test]
  fn a_moon_in_the_way_hides_a_ship() {
    let mut entities = duel_round_a_moon();
    entities.ships.get_mut("Shooter").unwrap().contacts.push("Target".to_string());
    let snapshot = entities.ship_deep_copy();
    let effects = entities.detection_pass(
      &snapshot,
      &HashSet::new(),
      &BoostMap::default(),
      &mut SmallRng::seed_from_u64(1),
    );
    let lines = lines(&effects);
    assert!(
      lines
        .iter()
        .any(|line| line == "Shooter has lost sensor contact with Target: Moon is in the way."),
      "{lines:?}"
    );
    assert_eq!(entities.ships["Shooter"].contacts, Vec::<String>::new());
    assert_eq!(
      entities.ships["Target"].contacts,
      Vec::<String>::new(),
      "nor does the Target find her"
    );
    // Clear of the moon, the same pair do find each other.
    entities.planets.clear();
    let snapshot = entities.ship_deep_copy();
    entities.detection_pass(
      &snapshot,
      &HashSet::new(),
      &BoostMap::default(),
      &mut SmallRng::seed_from_u64(1),
    );
    assert_eq!(entities.ships["Target"].contacts, vec!["Shooter".to_string()]);
  }

  /// A salvo of one reads as a lone missile always has.
  #[test]
  fn a_salvo_of_one_reads_as_a_missile() {
    let mut entities = duel();
    entities.launch_missile("Shooter", "Target", missile_rack(), 1).unwrap();
    let lines = lines(&resolve(&mut entities, 3));
    assert!(lines.iter().any(|l| l.starts_with("Shooter missile -> Target")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("salvo")), "{lines:?}");
  }

  /// Point defence is the ship's pool for the round, drained missile by
  /// missile across every salvo that arrives, not one salvo's worth.
  #[test]
  fn point_defence_drains_across_salvoes() {
    let mut entities = duel();
    entities.launch_missile("Shooter", "Target", missile_rack(), 6).unwrap();
    entities.launch_missile("Shooter", "Target", missile_rack(), 6).unwrap();
    entities.ships.get_mut("Target").unwrap().set_point_defense_pool(8);
    let lines = lines(&resolve(&mut entities, 1));

    assert!(
      lines.contains(&"8 missiles destroyed by Target's point defence.".to_string()),
      "{lines:?}"
    );
    // The first salvo arrives first and is wiped out; the second loses two
    // and the other four roll.
    assert!(
      lines
        .iter()
        .any(|l| l.contains("missile salvo (6, 2 shot down) -> Target") && l.contains(" of 4 hit")),
      "{lines:?}"
    );
    assert_eq!(lines.iter().filter(|l| l.contains("salvo")).count(), 1, "{lines:?}");
    assert!(entities.missiles.is_empty());
  }

  /// A torpedo still costs two points, and a point left over cannot stop
  /// half of one.
  #[test]
  fn torpedoes_cost_two_inside_a_salvo() {
    let mut entities = duel();
    let tube = Weapon::single(WeaponType::Torpedo, WeaponMount::Barbette);
    entities.launch_missile("Shooter", "Target", tube, 3).unwrap();
    entities.ships.get_mut("Target").unwrap().set_point_defense_pool(5);
    let lines = lines(&resolve(&mut entities, 1));
    assert!(
      lines.contains(&"2 torpedos destroyed by Target's point defence.".to_string()),
      "{lines:?}"
    );
    assert!(lines.iter().any(|l| l.contains("torpedo salvo (3, 2 shot down)")), "{lines:?}");
  }

  fn salvo_at(name: &str, target: &str, count: u16) -> Missile {
    let mut missile = Missile::default();
    missile.set_name(name.to_string());
    missile.target = target.to_string();
    missile.count = count;
    missile
  }

  /// Jamming picks its missiles from everything coming at the ship, not from
  /// one salvo, and a salvo that loses some flies on with the rest.
  #[test]
  fn jamming_destroys_missiles_across_salvoes() {
    let mut entities = Entities::default();
    let mut crew = Crew::default();
    crew.set_skill(Skills::Sensors, 4);
    let mut ship = Ship::default();
    ship.set_crew(crew);
    ship.set_name("defender".to_string());
    entities.ships.insert("defender".to_string(), ship);
    for (name, count) in [("a", 5), ("b", 5), ("c", 5)] {
      entities.missiles.insert(name.to_string(), salvo_at(name, "defender", count));
    }
    entities.check_references().unwrap();

    // Every die a 6: the same check that destroys seven missiles in
    // `test_jam_missiles`.
    let actions = vec![("defender".to_string(), vec![ShipAction::JamMissiles { operator: 0 }])];
    let effects = entities.sensor_actions(&actions, &BoostMap::default(), &mut StepRng::new(5, 0));

    let left: u16 = entities.missiles.values().map(|m| m.count).sum();
    assert_eq!(left, 15 - 7, "seven missiles jammed out of fifteen");
    let lines = lines(&effects);
    let reported: u16 = lines
      .iter()
      .filter_map(|l| {
        l.strip_prefix("defender's jamming destroys ")
          .and_then(|rest| rest.split(' ').next())
          .and_then(|n| n.parse::<u16>().ok())
      })
      .sum();
    assert_eq!(reported, 7, "the lines add up to what was destroyed: {lines:?}");
  }

  /// Orders for mounts a ship doesn't have, and for ships that aren't there,
  /// are dropped; the rest stay, including those of a craft aboard a carrier.
  #[test]
  fn orders_without_weapons_are_dropped() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship("Exec".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    let mounts = design.weapons.len();
    assert!(mounts > 0);
    let defend = |weapon_id| ShipAction::PointDefenseAction {
      weapon_id,
      protecting: None,
    };
    let jam = ShipAction::JamMissiles { operator: 0 };
    let craft = Ship::new("Craft".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.ships.get_mut("Exec").unwrap().embarked.push(craft);
    entities.actions = vec![
      (
        "Exec".to_string(),
        vec![
          defend(mounts - 1),
          defend(mounts),
          ShipAction::ReloadAction {
            weapon_id: usize::MAX,
            warhead: None,
          },
          jam.clone(),
        ],
      ),
      ("Craft".to_string(), vec![defend(0), defend(mounts)]),
      ("Gone".to_string(), vec![defend(0), jam.clone()]),
    ];
    entities.drop_orders_without_weapons();
    assert_eq!(
      entities.actions,
      vec![
        ("Exec".to_string(), vec![defend(mounts - 1), jam.clone()]),
        ("Craft".to_string(), vec![defend(0)]),
        ("Gone".to_string(), vec![jam]),
      ]
    );
  }

  /// A planet can't go round itself, or round one that goes round it.
  #[test]
  fn planets_cannot_orbit_in_a_loop() {
    let mut entities = Entities::default();
    let mut add = |name: &str, primary: Option<&str>| {
      entities.add_planet(
        name.to_string(),
        Vec3::zero(),
        "blue".to_string(),
        primary.map(str::to_string),
        1.0e6,
        1.0e24,
        vec![],
      )
    };
    add("Star", None).unwrap();
    add("World", Some("Star")).unwrap();
    add("Moon", Some("World")).unwrap();
    assert!(add("Star", Some("Star")).is_err());
    assert!(add("Star", Some("Moon")).is_err());
    assert!(add("Moon", Some("Star")).is_ok());
    assert!(entities.planets["Star"].primary.is_none());
  }

  /// A scenario file is refused if its planets go round each other, whether
  /// or not another planet orbits one of them, and loaded if they don't.
  #[test]
  fn a_scenario_file_with_looping_planets_is_refused() {
    let load = |primaries: &[(&str, Option<&str>)]| {
      let planets: Vec<_> = primaries
        .iter()
        .enumerate()
        .map(|(place, (name, primary))| {
          serde_json::json!({
            "name": name, "position": [1_000_000_000 * place, 0.0, 0.0], "velocity": [0.0, 0.0, 0.0],
            "color": "blue", "radius": 1.0e6, "mass": 1.0e24, "primary": primary
          })
        })
        .collect();
      let file = serde_json::json!({"ships": [], "missiles": [], "planets": planets}).to_string();
      Entities::parse_bytes_with_ship_templates(file.as_bytes(), "loop.json", Arc::new(HashMap::new()))
    };
    assert!(load(&[("Star", Some("Star"))]).is_err());
    assert!(load(&[("World", Some("Moon")), ("Moon", Some("World"))]).is_err());
    assert!(load(&[
      ("A", Some("B")),
      ("B", Some("C")),
      ("C", Some("A")),
      ("Rock", Some("A"))
    ])
    .is_err());
    assert!(load(&[("Star", None), ("World", Some("Star")), ("Moon", Some("World"))]).is_ok());
  }

  /// Editing a ship to swap a laser for a launcher keeps the number of mounts
  /// the same, and the new launcher still starts loaded.
  #[test]
  fn a_launcher_fitted_in_place_of_a_laser_starts_loaded() {
    let laser = Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 2);
    let design = Arc::new(ShipDesignTemplate {
      name: "Laser boat".to_string(),
      displacement: 200,
      weapons: vec![laser.clone(), laser.clone()],
      ..ShipDesignTemplate::default()
    });
    let mut entities = Entities::default();
    let mut edit = |weapons| {
      let name = "Refit".to_string();
      entities.add_ship(name.clone(), Vec3::zero(), Vec3::zero(), &design, None, weapons);
      entities.ships[&name].loaded(1).missiles
    };
    assert_eq!(edit(None), 0);
    let rack = Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 2);
    assert_eq!(edit(Some(vec![laser, rack])), 12);
  }
}

/// Missiles and torpedoes of other types than the standard one: see
/// [`crate::warhead`].
#[cfg(test)]
mod warhead_tests {
  use super::*;
  use crate::ship::{Magazine, ScreenType, WeaponMount, WeaponType};
  use cgmath::Zero;
  use rand::rngs::SmallRng;
  use rand::SeedableRng;

  fn launcher(kind: WeaponType) -> Weapon {
    if kind == WeaponType::Torpedo {
      Weapon::single(kind, WeaponMount::Barbette)
    } else {
      Weapon::uniform(kind, WeaponMount::Turret, 3)
    }
  }

  /// Two ships so close that a launch arrives in the same round. Shooter has
  /// a missile turret and a torpedo barbette, loaded from `magazine`. Target has no
  /// armour, two nuclear dampers and a sandcaster, and is big enough to take no
  /// criticals from single missiles.
  fn duel(magazine: Magazine) -> Entities {
    let design = |weapons, magazine| {
      Arc::new(ShipDesignTemplate {
        name: "Hulk".to_string(),
        displacement: 3_000,
        hull: 100_000,
        armor: 0,
        power: 100_000,
        weapons,
        screens: vec![ScreenType::NuclearDamper; 2],
        magazine,
        ..ShipDesignTemplate::default()
      })
    };
    let shooter = design(vec![launcher(WeaponType::Missile), launcher(WeaponType::Torpedo)], magazine);
    let target = design(
      vec![Weapon::uniform(WeaponType::Sand, WeaponMount::Turret, 1)],
      Magazine::default(),
    );
    let mut entities = Entities::default();
    entities.add_ship("Shooter".to_string(), Vec3::zero(), Vec3::zero(), &shooter, None, None);
    let away = Vec3::new(100_000.0, 0.0, 0.0);
    entities.add_ship("Target".to_string(), away, Vec3::zero(), &target, None, None);
    entities
  }

  fn target(entities: &mut Entities) -> &mut Ship {
    entities.ships.get_mut("Target").unwrap()
  }

  /// Moves everything and turns the ion losses over, as a round does.
  fn update(entities: &mut Entities, seed: u64) -> String {
    let snapshot = entities.ship_deep_copy();
    let effects = entities.update_all(&snapshot, &BoostMap::default(), &mut SmallRng::seed_from_u64(seed));
    entities.ships.values_mut().for_each(Ship::turn_over_ion_losses);
    effects
      .iter()
      .filter(|effect| matches!(effect, EffectMsg::Message { .. }))
      .map(EffectMsg::rendered)
      .collect::<Vec<_>>()
      .join("\n")
  }

  fn salvo(entities: &mut Entities, kind: WeaponType, count: u16, warhead: Warhead) {
    entities
      .launch_salvo("Shooter", "Target", launcher(kind), count, warhead)
      .unwrap();
  }

  /// An ion missile takes Power and no hull, and the target is without that
  /// Power through her next full round.
  #[test]
  fn ion_missiles_take_power_through_the_next_round() {
    let mut entities = duel(Magazine::default());
    let full = target(&mut entities).available_power();
    salvo(&mut entities, WeaponType::Missile, 12, Warhead::Ion);
    let said = update(&mut entities, 3);
    assert!(said.contains("ion missile salvo (12)"), "{said}");
    assert!(said.contains("power lost for the next"), "{said}");
    assert_eq!(said.lines().count(), 1, "one line for the salvo: {said}");
    let target_ship = target(&mut entities);
    assert_eq!(target_ship.get_current_hull_points(), 100_000);
    assert!(target_ship.available_power() < full, "still short in her next round");
    let rounds = target_ship.ion_rounds;
    assert!((1..=3).contains(&rounds), "{rounds}");
    for _ in 0..rounds {
      update(&mut entities, 3);
    }
    assert_eq!(target(&mut entities).available_power(), full);
  }

  /// Ion missiles that hit round after round don't keep each other's losses
  /// going: each round she is short only of what was said the round before.
  #[test]
  fn ion_missiles_in_consecutive_rounds_do_not_pile_up() {
    let mut entities = duel(Magazine::default());
    let full = target(&mut entities).available_power();
    // By how many rounds after the hit each loss still runs.
    let mut running = [0_u32; 4];
    let mut hits = 0;
    for seed in 0..30 {
      salvo(&mut entities, WeaponType::Missile, 1, Warhead::Ion);
      let said = update(&mut entities, seed);
      running.rotate_left(1);
      running[3] = 0;
      if let Some((_, tail)) = said.split_once(" loses ") {
        let power: u32 = tail.split(' ').next().unwrap().parse().unwrap();
        let rounds = (1..=3).find(|n| said.contains(&format!("the next {n} rounds"))).unwrap_or(1);
        for left in &mut running[..rounds] {
          *left += power;
        }
        hits += 1;
      }
      let target = target(&mut entities);
      assert_eq!(full - target.available_power(), running[0], "seed {seed}: {said}");
      assert_eq!(target.ion_power_loss, running[0]);
    }
    assert!(hits >= 6, "{hits}");
  }

  /// A hit is reported at what it costs in the round it counts for, even when
  /// an earlier one has left nothing in this round.
  #[test]
  fn an_ion_missile_hit_is_counted_in_the_next_round() {
    let mut entities = duel(Magazine::default());
    target(&mut entities).apply_ion_damage(100_000, 1);
    target(&mut entities).turn_over_ion_losses();
    assert_eq!(target(&mut entities).available_power(), 0);
    salvo(&mut entities, WeaponType::Missile, 12, Warhead::Ion);
    let said = update(&mut entities, 3);
    let left = target(&mut entities).available_power();
    assert!(left > 0 && left < 100_000, "{said}");
    assert!(said.contains(&format!("{} power lost", 100_000 - left)), "{said}");
  }

  /// A type sent with a gun's order means nothing: the shot is the same, and it
  /// spends no nuclear dampers.
  #[test]
  fn a_type_sent_with_a_gun_is_ignored() {
    let shoot = |warhead| {
      let mut entities = duel(Magazine::default());
      let beam = Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 3);
      let mut design = (*entities.ships["Shooter"].design).clone();
      design.weapons = vec![beam];
      entities.add_ship("Shooter".to_string(), Vec3::zero(), Vec3::zero(), &Arc::new(design), None, None);
      target(&mut entities).set_screen_pool(vec![Some(20); 2]);
      let said = fire(&mut entities, warhead);
      (said, serde_json::to_value(&entities).unwrap())
    };
    let plain = shoot(None);
    assert!(plain.0.contains("beam"), "{}", plain.0);
    assert_eq!(shoot(Some(Warhead::Nuclear)), plain);
  }

  /// Nuclear dampers take what they rolled off the round's nuclear missiles
  /// as a whole, and the radiation with it.
  #[test]
  fn dampers_take_the_nuclear_missiles_of_a_round_as_one() {
    let hit = |dampers: Vec<Option<u32>>| {
      let mut entities = duel(Magazine::default());
      target(&mut entities).set_screen_pool(dampers);
      for _ in 0..2 {
        salvo(&mut entities, WeaponType::Missile, 6, Warhead::Nuclear);
      }
      let said = update(&mut entities, 5);
      let ship = target(&mut entities);
      (100_000 - ship.get_current_hull_points(), ship.radiation_hull_lost, said)
    };
    let (open, radiation, said) = hit(vec![None, None]);
    assert!(said.contains("nuclear missile salvo (6)"), "{said}");
    assert!(open > 60 && open % 10 == 0, "{open}");
    assert_eq!(radiation, open);
    let (damped, radiation, _) = hit(vec![Some(25), Some(30)]);
    assert_eq!((damped, radiation), (open - 55, 0));
    let (failed, radiation, _) = hit(vec![Some(0), None]);
    assert_eq!((failed, radiation), (open, open), "a failed check does nothing");
  }

  /// Dampers go on one at a time, no more than the damage needs, and one
  /// already angled at a fusion gun is spent for the round.
  #[test]
  fn dampers_are_used_as_needed_and_once_a_round() {
    let mut entities = duel(Magazine::default());
    let ship = target(&mut entities);
    ship.set_screen_pool(vec![Some(12), Some(20)]);
    assert_eq!(ship.damp_nuclear(10).reduction, 10);
    assert_eq!(ship.screen_pool, vec![None, Some(20)], "one was enough");
    let second = ship.damp_nuclear(50);
    assert_eq!((second.reduction, second.screens), (22, 1), "2 left over, and the other's 20");
    assert_eq!(ship.damp_nuclear(50).reduction, 0);

    ship.clear_point_defense();
    ship.set_screen_pool(vec![Some(12), Some(20)]);
    assert_eq!(ship.angle_screens(&[(WeaponType::Fusion, 100)])[0].reduction, 32);
    let spent = ship.damp_nuclear(50);
    assert_eq!((spent.reduction, spent.stops_radiation), (0, false));
  }

  /// Sand meets bomb-pumped torpedoes, a canister each, and no other kind.
  #[test]
  fn sand_meets_bomb_pumped_torpedoes() {
    for (warhead, canisters) in [(Warhead::BombPumped, 19), (Warhead::Standard, 20)] {
      let mut entities = duel(Magazine::default());
      let snapshot = entities.ship_deep_copy();
      entities.fire_actions(
        &[],
        &[],
        &HashMap::new(),
        &snapshot,
        &BoostMap::default(),
        &mut SmallRng::seed_from_u64(1),
      );
      assert_eq!(target(&mut entities).sand_left.len(), 1);
      salvo(&mut entities, WeaponType::Torpedo, 3, warhead);
      let said = update(&mut entities, 1);
      assert_eq!(target(&mut entities).loaded(0).sand, canisters, "{said}");
      assert_eq!(said.contains("sand ->"), warhead == Warhead::BombPumped, "{said}");
    }
  }

  /// Point defence has DM-2 against a bomb-pumped torpedo, so the missiles
  /// that much of each check would have stopped don't count against one.
  #[test]
  fn point_defence_stops_fewer_bomb_pumped_torpedoes() {
    let mut entities = duel(Magazine::default());
    let ship = target(&mut entities);
    ship.set_point_defense_pool(7);
    ship.bomb_pumped_penalty = 4;
    let torpedo = WeaponType::Torpedo;
    assert!(ship.take_interception(torpedo, Warhead::BombPumped));
    assert!(!ship.take_interception(torpedo, Warhead::BombPumped));
    assert!(ship.take_interception(torpedo, Warhead::Plasma), "5 points are left");

    // Missiles that come first use up what is no use against the torpedoes.
    ship.set_point_defense_pool(10);
    ship.bomb_pumped_penalty = 4;
    for _ in 0..4 {
      assert!(ship.take_interception(WeaponType::Missile, Warhead::Standard));
    }
    for _ in 0..3 {
      assert!(ship.take_interception(torpedo, Warhead::BombPumped));
    }
    assert!(!ship.take_interception(torpedo, Warhead::BombPumped));
  }

  /// A plasma torpedo ignores ten points of armour.
  #[test]
  fn a_plasma_torpedo_ignores_ten_armour() {
    let lost = |armour, warhead| {
      let mut entities = duel(Magazine::default());
      target(&mut entities).current_armor = armour;
      salvo(&mut entities, WeaponType::Torpedo, 3, warhead);
      update(&mut entities, 2);
      100_000 - target(&mut entities).get_current_hull_points()
    };
    assert!(lost(0, Warhead::Plasma) > 0);
    assert_eq!(lost(0, Warhead::Plasma), lost(10, Warhead::Plasma));
    assert!(lost(10, Warhead::Plasma) > lost(11, Warhead::Plasma));
  }

  /// Each type burns at its own Thrust (High Guard pp. 38 and 41).
  #[test]
  fn each_type_burns_at_its_own_thrust() {
    let mut entities = duel(Magazine::default());
    target(&mut entities).set_position(Vec3::new(1.0e9, 0.0, 0.0));
    for (warhead, thrust) in [
      (Warhead::Standard, 10.0),
      (Warhead::LongRange, 15.0),
      (Warhead::Ion, 12.0),
    ] {
      salvo(&mut entities, WeaponType::Missile, 1, warhead);
      let (name, missile) = entities.missiles.iter().next().unwrap();
      assert!((missile.acceleration.magnitude() - thrust * G).abs() < 1e-6, "{warhead:?}");
      let name = name.clone();
      entities.missiles.remove(&name);
    }
  }

  /// Fires mount 0 of Shooter at Target, asking for `warhead`.
  fn fire(entities: &mut Entities, warhead: Option<Warhead>) -> String {
    let order = ShipAction::FireAction {
      weapon_id: 0,
      target: "Target".to_string(),
      called_shot_system: None,
      firing_kind: None,
      salvo_size: None,
      warhead,
      fire_control_dm: 0,
      computer_fired: true,
    };
    for ship in entities.ships.values_mut() {
      let other = if ship.get_name() == "Shooter" {
        "Target"
      } else {
        "Shooter"
      };
      ship.contacts = vec![other.to_string()];
      ship.set_crew(Crew::default());
      ship.get_crew_mut().add_gunnery(1);
    }
    let snapshot = entities.ship_deep_copy();
    entities
      .fire_actions(
        &[("Shooter".to_string(), vec![order])],
        &[],
        &HashMap::new(),
        &snapshot,
        &BoostMap::default(),
        &mut SmallRng::seed_from_u64(1),
      )
      .iter()
      .map(EffectMsg::rendered)
      .collect::<Vec<_>>()
      .join("\n")
  }

  /// A launch is of the type asked for, and comes out of that type's load.
  /// With none asked for it is standard missiles first, then what there is.
  #[test]
  fn a_launch_is_of_the_type_asked_for() {
    let mut entities = duel(Magazine {
      missiles: 24,
      ion_missiles: 12,
      ..Magazine::default()
    });
    let held = |entities: &Entities| {
      let load = entities.ships["Shooter"].loaded(0);
      (load.missiles, load.ion_missiles)
    };
    assert_eq!(held(&entities), (9, 3), "the mix of the whole stock, in full salvos");
    fire(&mut entities, None);
    assert_eq!(held(&entities), (6, 3));
    let said = fire(&mut entities, Some(Warhead::Ion));
    assert!(said.contains("launches 3 ion missile(s)"), "{said}");
    assert_eq!(held(&entities), (6, 0));
    let said = fire(&mut entities, Some(Warhead::Ion));
    assert!(said.contains("out of ion missiles; 9 in stores"), "{said}");
    let said = fire(&mut entities, Some(Warhead::Plasma));
    assert!(!said.contains("launches"), "no missile has a plasma warhead: {said}");
    let ship = entities.ships.get_mut("Shooter").unwrap();
    ship.loaded[0] = Magazine {
      ion_missiles: 3,
      ..Magazine::default()
    };
    let said = fire(&mut entities, None);
    assert!(said.contains("launches 3 ion missile(s)"), "{said}");
    let launched = entities.missiles.values().map(|missile| missile.warhead);
    assert_eq!(launched.filter(|warhead| *warhead == Warhead::Ion).count(), 2);
  }

  /// A ship can be added with the munitions a player chooses, up to a limit.
  #[test]
  fn a_ship_is_added_with_the_munitions_asked_for() {
    let mut entities = duel(Magazine::default());
    let design = entities.ships["Shooter"].design.clone();
    let mut place = |magazine: Magazine| {
      let ship = serde_json::json!({
        "name": "New", "position": [0, 0, 0], "velocity": [0, 0, 0], "design": "Hulk", "magazine": magazine,
      });
      entities.place_ship(serde_json::from_value(ship).unwrap(), &design)?;
      Ok::<_, String>(entities.ships["New"].aboard())
    };
    let magazine = Magazine {
      missiles: 6,
      nuclear_missiles: 40,
      ..Magazine::default()
    };
    assert_eq!(place(magazine), Ok(magazine));
    let magazine = Magazine {
      plasma_torpedoes: crate::limits::MAX_MUNITIONS + 1,
      ..Magazine::default()
    };
    assert!(place(magazine).is_err());
  }

  /// The type is on the wire only when it isn't standard.
  #[test]
  fn only_other_types_are_written() {
    let mut entities = duel(Magazine::default());
    salvo(&mut entities, WeaponType::Missile, 1, Warhead::Standard);
    salvo(&mut entities, WeaponType::Missile, 1, Warhead::BombPumped);
    let written: Vec<String> = entities
      .missiles
      .values()
      .map(|missile| serde_json::to_string(missile).unwrap())
      .collect();
    assert!(!written[0].contains("warhead"), "{}", written[0]);
    assert!(written[1].contains(r#""warhead":"BombPumped""#), "{}", written[1]);
    let read: Missile = serde_json::from_str(&written[1]).unwrap();
    assert_eq!(read.warhead, Warhead::BombPumped);
  }
}
