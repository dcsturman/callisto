/**
 * All the payloads used from the client to the server.  Some are not terribly meaningful or complex, but putting them all
 * here for completeness.
 */
use std::collections::HashMap;

use super::action::{ShipAction, ShipActionList};
use super::computer::FlightPathResult;
use super::crew::Crew;
use super::entity::{Entities, MetaData, OpeningView};
use super::gravity::CourseGravity;
use super::planet::PlanetVisualEffect;
use super::ship::{AiReport, Controller, Magazine, ShipDesignTemplate, Team, Weapon, WeaponType};
use super::software::Software;
use super::warhead::Warhead;
use serde::{Deserialize, Deserializer, Serialize};
use serde_with::{serde_as, skip_serializing_none};
use std::fmt::Debug;
use std::fmt::Display;

use super::entity::Vec3;
use super::ship::FlightPlan;
use strum_macros::IntoStaticStr;
use ts_rs::TS;

/// Reads a number written either as a JSON number or as a string, such as `"5.97e24"`.
///
/// # Arguments
/// * `deserializer` - Where the value is read from.
///
/// # Returns
/// The number.
///
/// # Errors
/// Returns an error if the value is neither a number nor a string that parses as one.
pub(crate) fn deserialize_f64_flexible<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
  D: Deserializer<'de>,
{
  #[derive(Deserialize)]
  #[serde(untagged)]
  enum F64OrString {
    Number(f64),
    String(String),
  }

  match F64OrString::deserialize(deserializer)? {
    F64OrString::Number(n) => Ok(n),
    F64OrString::String(s) => s.parse::<f64>().map_err(serde::de::Error::custom),
  }
}

#[skip_serializing_none]
#[derive(Serialize, Deserialize, TS)]
pub struct LoginMsg {
  pub code: String,
}

/// A service logging in: the AI service, with a Google identity token on
/// Cloud Run or the shared secret locally. See `service_auth`.
#[derive(Serialize, Deserialize, TS)]
pub struct ServiceLoginMsg {
  pub token: String,
}

impl std::fmt::Debug for ServiceLoginMsg {
  // Requests are logged; the token must not be.
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("ServiceLoginMsg { token: <redacted> }")
  }
}

// Custom Display implementation to redact the authentication code
impl Debug for LoginMsg {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "LoginMsg {{ code: [REDACTED] }}")
  }
}

#[serde_as]
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, PartialEq, TS)]
#[ts(optional_fields)]
pub struct AuthResponse {
  pub email: String,
  pub scenario: Option<String>,
  pub roles: Option<Vec<Role>>,
  pub ship: Option<String>,
  /// Whether this user may start games with AI crews: the client shows the
  /// choice only when it is true.
  #[serde(default)]
  pub ai_allowed: bool,
}

#[serde_as]
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, TS)]
#[ts(optional_fields)]
pub struct AddShipMsg {
  pub name: String,
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  pub position: Vec3,
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  pub velocity: Vec3,
  pub design: String,
  pub crew: Option<Crew>,
  /// The ship's armament.  Absent (or null) means it uses its design's weapons.
  pub weapons: Option<Vec<Weapon>>,
  /// Every missile, torpedo and sand barrel she carries, in her mounts and
  /// stores together. Absent means what she has now or, for a new ship or a
  /// change of armament, what her design carries.
  pub magazine: Option<Magazine>,
  /// Emissions the ship starts with. Absent means the defaults: active sensors
  /// up, and not transmitting. A scenario that wants a ship squawking — a
  /// merchant that believes all is well, say — sets `transmitting` explicitly.
  #[serde(default)]
  pub active_sensors: Option<bool>,
  #[serde(default)]
  pub transmitting: Option<bool>,
  /// Which side the ship is on. Absent leaves it unaligned.
  #[serde(default)]
  pub team: Option<Team>,
  /// Ships this one already has a sensor contact on.
  ///
  /// Scenarios open with no contacts — ships have to find each other — so this
  /// is how a scenario is *authored* as already engaged rather than as an
  /// approach. Absent means none.
  #[serde(default)]
  pub contacts: Option<Vec<String>>,
  /// Software aboard, replacing the design's list.
  ///
  /// Absent means the design's own. A scenario that fits a raider with Evade
  /// it was never sold with says so here.
  #[serde(default)]
  pub software: Option<Vec<Software>>,
  /// Switchable features the ship starts with running, by index into the
  /// design's `features` list.
  ///
  /// A Harrier's holographic hull is off at the dock, so absent means the
  /// design's own defaults. A scenario that opens with the projector already
  /// up says so here.
  #[serde(default)]
  pub features_on: Option<Vec<usize>>,
  /// Whether the ship starts crewed by people or by the AI service. Absent
  /// means people.
  #[serde(default)]
  pub controller: Option<Controller>,
  /// Standing orders the ship starts with.
  #[serde(default)]
  pub orders: Option<String>,
  /// The carrier this ship starts aboard, in one of her berths and off the
  /// plot, as a scenario file's `aboard` does. Absent puts her in space.
  #[serde(default)]
  pub aboard: Option<String>,
  /// Hold her in reserve, out of play until the referee releases her, or
  /// bring a reserve back into play. Absent leaves her where she is, in play
  /// for a new ship, unless `aboard` sends her to a carrier, which ends her
  /// time in reserve.
  #[serde(default)]
  pub reserve: Option<bool>,
}

/// Start or stop one software package.
///
/// Not an action: the rules put no combat cost on choosing what the computer
/// runs, and the engineer already has one order a round to spend. It takes
/// effect for the round being given.
#[derive(Serialize, Deserialize, Debug, TS)]
pub struct SetSoftwareRunning {
  pub ship_name: String,
  pub software: Software,
  pub running: bool,
}

#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, TS)]
#[ts(optional_fields)]
pub struct SetPilotActions {
  pub ship_name: String,
  pub dodge_thrust: Option<u8>,
  pub assist_gunners: Option<bool>,
  /// Turn the flight computer's safeties off (`true`) or back on: with them
  /// off it will fly a course into a planet and will not take the helm to
  /// avoid one.
  #[serde(default)]
  pub safeties_off: Option<bool>,
}

impl SetPilotActions {
  #[must_use]
  pub fn new(ship_name: &str) -> Self {
    SetPilotActions {
      ship_name: ship_name.to_string(),
      dodge_thrust: None,
      assist_gunners: None,
      safeties_off: None,
    }
  }
}

/// Pick what a ship's holographic hull makes her look like to everyone outside
/// her side. `None` makes it show the ship as she is.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, TS)]
#[ts(optional_fields)]
pub struct SetDisguise {
  pub ship_name: String,
  pub disguise: Option<DisguiseChoice>,
}

/// A name and a class for a holographic hull to show.
#[derive(Serialize, Deserialize, Debug, TS)]
pub struct DisguiseChoice {
  pub name: String,
  /// The class, by its design's name.
  pub design: String,
}

/// Set which side a ship is on. `None` makes it unaligned.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, TS)]
#[ts(optional_fields)]
pub struct SetShipTeam {
  pub ship_name: String,
  pub team: Option<Team>,
}

/// Put ships in a squadron, or (`None`) take them out of theirs. All must be
/// on one team, and the squadron may hold at most
/// [`MAX_SQUADRON`](crate::ship::MAX_SQUADRON) ships afterwards. A new name
/// makes a new squadron; taking every ship out of one dissolves it.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, TS)]
#[ts(optional_fields)]
pub struct SetSquadron {
  pub ships: Vec<String>,
  pub squadron: Option<String>,
}

/// Rename a team's squadron.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, TS)]
#[ts(optional_fields)]
pub struct RenameSquadron {
  pub team: Option<Team>,
  pub from: String,
  pub to: String,
}

/// Hand a ship to the AI service, or take it back.
#[derive(Serialize, Deserialize, Debug, TS)]
pub struct SetShipController {
  pub ship_name: String,
  pub controller: Controller,
}

/// The AI service's report on a ship's round. `None` clears it.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, TS)]
#[ts(optional_fields)]
pub struct SetAiReport {
  pub ship_name: String,
  #[serde(default)]
  pub report: Option<AiReport>,
}

/// Give standing orders. `None`, or an empty string, clears them. `scope`
/// says whose: this ship's own (the default), her squadron's, or her team's
/// whole fleet's -- each ship of which carries a copy.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, TS)]
pub struct SetOrders {
  pub ship_name: String,
  #[serde(default)]
  #[ts(optional)]
  pub orders: Option<String>,
  #[serde(default, skip_serializing_if = "OrdersScope::is_ship")]
  pub scope: OrdersScope,
}

/// Whose orders a [`SetOrders`] gives.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default, TS)]
pub enum OrdersScope {
  #[default]
  Ship,
  Squadron,
  Fleet,
}

impl OrdersScope {
  #[must_use]
  pub fn is_ship(&self) -> bool {
    *self == OrdersScope::Ship
  }
}

/// Set a ship's emissions: whether it runs active sensors, and whether it is
/// radiating on RF (transponder or radio comms).
///
/// Both are `Option` so a client can change one without restating the other.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, TS)]
#[ts(optional_fields)]
pub struct SetShipEmissions {
  pub ship_name: String,
  #[serde(default)]
  pub active_sensors: Option<bool>,
  #[serde(default)]
  pub transmitting: Option<bool>,
  /// Whether the ship shares its sensor picture with its team. Turning it on
  /// forces `transmitting` on, since sharing means broadcasting.
  #[serde(default)]
  pub handoff_sensors: Option<bool>,
}

/// One launch from one mount, as combat reports it to the round. It is not
/// sent to clients: they see the missile itself once it is in the game.
#[derive(Debug)]
pub struct LaunchMissileMsg {
  pub source: String,
  pub target: String,
  /// The launching mount with only the guns that fired, all of one type: see
  /// [`Missile::weapon`](crate::missile::Missile::weapon).
  pub weapon: Weapon,
  /// Missiles in the salvo: one launch from one mount flies as one object.
  pub count: u16,
  /// The type of missile or torpedo in it.
  pub warhead: Warhead,
  /// Which of the source's mounts threw it, so the launch is taken out of
  /// that mount's load.
  pub mount: usize,
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug, TS)]
pub struct AddPlanetMsg {
  pub name: String,
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  pub position: Vec3,
  pub color: String,
  pub primary: Option<String>,
  #[serde(deserialize_with = "deserialize_f64_flexible")]
  pub radius: f64,
  #[serde(deserialize_with = "deserialize_f64_flexible")]
  pub mass: f64,
  #[serde(default)]
  pub visual_effects: Vec<PlanetVisualEffect>,
}

pub type RemoveEntityMsg = String;

#[derive(Serialize, Deserialize, Debug, TS)]
pub struct RenameEntityMsg {
  pub current: String,
  pub new_name: String,
}

#[derive(Serialize, Deserialize, Debug, TS)]
pub struct SetPlanMsg {
  pub name: String,
  pub plan: FlightPlan,
}

/// What a course is plotted to.
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, TS)]
pub enum CourseTarget {
  /// A ship or planet, by name: the server knows where it is, how it is
  /// moving, and what the pilot's sensors can tell of it.
  Entity(String),
  /// A point in space, in metres. A point does not move.
  Point(
    #[serde_as(as = "Vec3asVec")]
    #[ts(as = "[f64; 3]")]
    Vec3,
  ),
  /// The jump shadow's edge: the nearest point to her clear of every body's
  /// 100-diameter limit, at rest relative to the system's star (see
  /// [`crate::entity::Entities::jump_shadow`]).
  JumpShadow,
}

/// The pilot's changes to the target as the computer filled it in: each one
/// given replaces what the computer would use.
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, TS)]
#[ts(optional_fields)]
pub struct TargetOverrides {
  #[serde(
    default,
    skip_serializing_if = "Option::is_none",
    with = "::serde_with:: As :: < Option < Vec3asVec > >"
  )]
  #[ts(as = "Option<[f64; 3]>")]
  pub position: Option<Vec3>,
  #[serde(
    default,
    skip_serializing_if = "Option::is_none",
    with = "::serde_with:: As :: < Option < Vec3asVec > >"
  )]
  #[ts(as = "Option<[f64; 3]>")]
  pub velocity: Option<Vec3>,
  /// In m/s^2.
  #[serde(
    default,
    skip_serializing_if = "Option::is_none",
    with = "::serde_with:: As :: < Option < Vec3asVec > >"
  )]
  #[ts(as = "Option<[f64; 3]>")]
  pub acceleration: Option<Vec3>,
}

/// What the pilot asks of the navigation computer, as the helm's mode slider
/// offers it.
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, TS)]
#[ts(optional_fields)]
pub enum CourseOrder {
  /// Meet the target and match its velocity, stopping `standoff` metres short
  /// of it. A standoff of `None` is the computer's default for the target.
  Navigate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    standoff: Option<f64>,
    #[serde(default)]
    #[ts(optional, as = "Option<_>")]
    overrides: TargetOverrides,
  },
  /// Burn straight at the target as it is now, and hold the burn. `thrust`
  /// in G; `None` is all the drive has after evasion and assisting gunners.
  Toward {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thrust: Option<f64>,
  },
  /// Burn straight away from the target as it is now, and hold the burn.
  Away {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thrust: Option<f64>,
  },
  /// Come to a stop where she is. Needs no target.
  Stop,
  /// Go into a circular orbit round the target planet, `altitude` metres
  /// above its surface, and fall round it. `None` is the computer's default
  /// height for the planet.
  Orbit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    altitude: Option<f64>,
  },
  /// Land on the target planet: come to a stop just above it, straight
  /// below where she is, and set down. Only a streamlined hull can land.
  Land,
  /// Burn as given, in m/s^2, and hold the burn. Needs no target.
  Manual {
    #[serde_as(as = "Vec3asVec")]
    #[ts(as = "[f64; 3]")]
    acceleration: Vec3,
  },
}

/// Ask the navigation computer for a course. Nothing is flown until the
/// course's plan is assigned with [`SetPlanMsg`].
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, TS)]
pub struct PlotCourseMsg {
  pub ship: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub target: Option<CourseTarget>,
  /// Fly the course with grav-comp off: her drive adds the course's burns and
  /// no more, and the pull bends her path, as a slingshot round a planet
  /// needs. Orbit and Land work grav-comp out for themselves, and Stop always
  /// holds against the pull, so all three ignore it.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub grav_comp_off: bool,
  pub order: CourseOrder,
}

/// The target as the navigation computer took it for a Navigate order, for the
/// pilot to see and change.
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, TS)]
#[ts(optional_fields)]
pub struct CourseTargetState {
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  pub position: Vec3,
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  pub velocity: Vec3,
  /// In m/s^2. Absent where the pilot's sensors cannot tell it: a ship she has
  /// no contact on, whose course is assumed steady.
  #[serde(
    default,
    skip_serializing_if = "Option::is_none",
    with = "::serde_with:: As :: < Option < Vec3asVec > >"
  )]
  #[ts(as = "Option<[f64; 3]>")]
  pub acceleration: Option<Vec3>,
  /// How far short of the target the course ends, in metres.
  pub standoff: f64,
}

/// A plotted course: the plan to assign, the route it flies, and what gravity
/// does to it.
#[derive(Serialize, Deserialize, Debug, PartialEq, TS)]
#[ts(optional_fields)]
pub struct CourseMsg {
  pub ship: String,
  #[serde(flatten)]
  pub course: FlightPathResult,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub gravity: Option<CourseGravity>,
  /// For a Navigate order: the target as the computer took it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub target: Option<CourseTargetState>,
  /// For an Orbit order: when the plan has her on the orbit, in seconds
  /// from now. Absent where it does not get her there.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub on_orbit_after: Option<f64>,
}

impl std::ops::Deref for CourseMsg {
  type Target = FlightPathResult;
  fn deref(&self) -> &FlightPathResult {
    &self.course
  }
}
pub type ShipActionMsg = ShipActionList;

pub const EMPTY_FIRE_ACTIONS_MSG: ShipActionMsg = vec![];

// We don't currently need this explicit type to document the response to a ListEntities (GET) request
// So including here as a comment for completeness.
// pub type ListEntitiesMsg = Entities;

#[serde_as]
#[derive(Serialize, Deserialize, PartialEq, Debug, Clone, TS)]
#[serde(tag = "kind")]
#[ts(optional_fields)]
pub enum EffectMsg {
  ShipImpact {
    // Use the name of the target impacted so that the UI can
    // properly place the explosion after all movement.
    target: String,
    // `position` is used as a backup in case the target isn't found
    // e.g. if it was destroyed and thus isn't at the entities for the client.
    #[serde_as(as = "Vec3asVec")]
    #[ts(as = "[f64; 3]")]
    position: Vec3,
  },
  ExhaustedMissile {
    #[serde_as(as = "Vec3asVec")]
    #[ts(as = "[f64; 3]")]
    position: Vec3,
  },
  ShipDestroyed {
    #[serde_as(as = "Vec3asVec")]
    #[ts(as = "[f64; 3]")]
    position: Vec3,
  },
  BeamHit {
    #[serde_as(as = "Vec3asVec")]
    #[ts(as = "[f64; 3]")]
    origin: Vec3,
    #[serde_as(as = "Vec3asVec")]
    #[ts(as = "[f64; 3]")]
    position: Vec3,
  },
  Message {
    /// The sentence, with placeholders where the ships go: `%s` for the
    /// subject, `%t` for the target, `%c` for a third party. The client
    /// substitutes the names so it can draw each one in its own colour; it
    /// never builds a sentence of its own.
    content: String,
    /// What kind of event this reports, so the client can colour the results
    /// log without parsing English out of `content`.
    ///
    /// Presentation only. The text stays server-authored -- the category is
    /// never enough to rebuild the sentence, and is not meant to be.
    #[serde(default)]
    category: MessageCategory,
    /// The ship the message is about: the subject, not the object. An attack
    /// is about the attacker, damage about the ship taking it.
    ///
    /// Required. Every message the server sends has a ship it is about, which
    /// is what makes "show me this ship's round" a complete answer rather
    /// than a mostly-complete one.
    ship: ShipRef,
    /// The ship acted upon, where the sentence has one: shot at, jammed,
    /// detected, handed a contact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<ShipRef>,
    /// A third ship the sentence names. Today that is the sensor hand-off and
    /// only the hand-off: "%s receives contact on %c from %t".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contact: Option<ShipRef>,
    /// How the number came out: "roll 7 + leadership 4 = 11 vs 8".
    ///
    /// Kept out of `content` because a round of results is read for what
    /// happened, and the arithmetic behind each line is what you go looking
    /// for afterwards. The client hangs it on a hover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    roll: Option<String>,
    /// Whether the check this message reports passed.
    ///
    /// `None` for the many messages that state something rather than resolve
    /// something -- a missile launch, a range band, a ship leaving play. The
    /// results log puts a tick or a cross against the ones that have an
    /// answer, so a referee can see how a round went without reading every
    /// line of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    succeeded: Option<bool>,
  },
}

/// One round's results, and which round they were.
///
/// The round is stated once for the batch rather than on every line. Without
/// it the only thing tying results to a round was arriving just before the
/// `EntityResponse` that opened the next one, which a client reading them to
/// decide the next round must not depend on.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, TS)]
pub struct EffectsMsg {
  /// The round these results resolved.
  pub round: u32,
  pub effects: Vec<EffectMsg>,
  /// The same round, added up: who was lost and to whom, who was hurt, and
  /// how each side's fire went. Omitted for a round where nothing was.
  #[serde(default, skip_serializing_if = "RoundSummary::is_empty")]
  pub summary: RoundSummary,
}

/// A round's results added up, for a fight too big to read line by line.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq, TS)]
pub struct RoundSummary {
  /// Ships destroyed this round, and craft lost in their carriers' berths.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub losses: Vec<Loss>,
  /// Ships that lost hull or took criticals this round and were not destroyed,
  /// including any that then jumped out or landed.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub damaged: Vec<Damaged>,
  /// Each side's fire this round.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub fire: Vec<SideFire>,
  /// Missiles and torpedoes launched, jammed or landed this round, by who
  /// launched them, at whom, and when.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub missiles: Vec<MissileFire>,
}

impl RoundSummary {
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.losses.is_empty() && self.damaged.is_empty() && self.fire.is_empty() && self.missiles.is_empty()
  }
}

/// A ship lost this round.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, TS)]
#[ts(optional_fields)]
pub struct Loss {
  pub ship: ShipRef,
  /// Who destroyed her: whoever took the most hull off her this round. For
  /// a craft lost aboard, whoever destroyed her carrier.
  pub by: Option<ShipRef>,
  /// The carrier she was lost in, for a craft lost in her berth.
  pub aboard: Option<String>,
  pub squadron: Option<String>,
  /// Her displacement, so the client can roll small craft up by squadron.
  pub tons: u32,
}

/// A ship that lost hull or took criticals this round and was not destroyed.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, TS)]
#[ts(optional_fields)]
pub struct Damaged {
  pub ship: ShipRef,
  /// Hull lost this round.
  pub hull_lost: u32,
  /// Hull left, and her whole hull.
  pub hull: u32,
  pub max_hull: u32,
  pub criticals: u32,
  /// Who hit her, most hull first.
  pub by: Vec<ShipRef>,
  pub squadron: Option<String>,
  pub tons: u32,
}

/// One ship's missiles or torpedoes at another, all launched in one round, and
/// what became of them in the round just played.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, TS)]
pub struct MissileFire {
  pub by: ShipRef,
  pub at: ShipRef,
  /// Missiles or torpedoes.
  pub kind: WeaponType,
  /// Their type. Left out when standard.
  #[serde(default, skip_serializing_if = "Warhead::is_standard")]
  pub warhead: Warhead,
  /// Rounds since they were launched: 0 for this round's.
  pub rounds_ago: u32,
  pub launched: u32,
  pub jammed: u32,
  pub hits: u32,
}

/// One side's fire in a round.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq, TS)]
#[ts(optional_fields)]
pub struct SideFire {
  /// `None` for ships on no side.
  pub team: Option<Team>,
  /// Attacks that got as far as a roll, missiles each counting as one.
  pub attacks: u32,
  pub hits: u32,
  /// Hull the side's hits took off the enemy.
  pub hull: u32,
  pub criticals: u32,
  /// The side's missiles stopped by point defence.
  pub intercepted: u32,
  /// Ships the side destroyed.
  pub kills: u32,
}

/// A ship named in a result: who it was, and whose side it was on.
///
/// The team travels with the message rather than being looked up when the
/// line is drawn, because a ship destroyed this round is gone from the entity
/// list by the time its results are read -- and those are the lines that
/// matter most. A result carries its own colours.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, TS)]
#[ts(optional_fields)]
pub struct ShipRef {
  pub name: String,
  /// `None` for a ship on no side, which draws grey.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub team: Option<Team>,
}

impl ShipRef {
  /// Named now, coloured later: `Entities::colour_results` stamps the team on
  /// every `ShipRef` once the round is over, from a roster taken before
  /// anything was destroyed.
  #[must_use]
  pub fn new(name: &str) -> Self {
    ShipRef {
      name: name.to_string(),
      team: None,
    }
  }
}

/// What a [`EffectMsg::Message`] is reporting.
///
/// Deliberately coarse: this exists so the results log can be coloured and
/// scanned, not so the client can reason about game state. Anything that needs
/// real structure gets its own `EffectMsg` variant instead.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default, TS)]
pub enum MessageCategory {
  /// An attack roll resolving, hit or miss, before damage is worked out.
  Attack,
  /// Damage reaching a ship -- including a hit stopped dead by armour or
  /// screens, which is still the story of that attack landing.
  Damage,
  /// A critical hit and what it broke.
  Critical,
  /// Sensor checks, contacts gained and lost, range bands opening and closing.
  Detection,
  /// Sensor pictures shared between team-mates, and why one could not be.
  Handoff,
  /// Engineer actions.
  Engineering,
  /// A captain's leadership roll and the boosts it bought.
  Leadership,
  /// A ship or missile leaving play.
  Destruction,
  /// Everything else: refused orders, errors, general notes.
  #[default]
  Info,
}

impl EngineerActionResult {
  /// The line this result puts in the log.
  ///
  /// The structure here -- the action, the check, the target number -- was
  /// only ever used to compose a sentence, and the client was composing it.
  /// It composes here instead, so every result reaches the log as a message
  /// like any other, with its ship bolded and its arithmetic on the hover.
  #[must_use]
  pub fn into_message(self) -> EffectMsg {
    let effect = EffectMsg::outcome(&self.ship_name, MessageCategory::Engineering, self.message, self.success);
    // A refusal has no roll behind it -- a jump with the astrogation station
    // out never got as far as dice -- and reports no arithmetic.
    match self.roll {
      Some(roll) => effect.rolled(roll),
      None if self.target == 0 => effect,
      None => effect.rolled(format!("{} vs {}", self.check, self.target)),
    }
  }
}

impl EffectMsg {
  /// A message about one ship: the subject of the sentence, not its object.
  ///
  /// Write the sentence with `%s` where the ship's name belongs rather than
  /// formatting the name into it -- the client needs to find it to draw it in
  /// the ship's own colour. The same goes for `%t` and `%c` below.
  #[must_use]
  pub fn about(ship: &str, category: MessageCategory, content: String) -> EffectMsg {
    EffectMsg::Message {
      content,
      category,
      ship: ShipRef::new(ship),
      target: None,
      contact: None,
      roll: None,
      succeeded: None,
    }
  }

  /// A message about one ship that reports how a check came out.
  #[must_use]
  pub fn outcome(ship: &str, category: MessageCategory, content: String, succeeded: bool) -> EffectMsg {
    EffectMsg::about(ship, category, content).resolved(succeeded)
  }

  /// The ship this one acts on: `%t` in the sentence.
  #[must_use]
  pub fn at(mut self, ship: &str) -> EffectMsg {
    if let EffectMsg::Message { target, .. } = &mut self {
      *target = Some(ShipRef::new(ship));
    }
    self
  }

  /// A third ship the sentence names: `%c`. The contact in a hand-off.
  #[must_use]
  pub fn on(mut self, ship: &str) -> EffectMsg {
    if let EffectMsg::Message { contact, .. } = &mut self {
      *contact = Some(ShipRef::new(ship));
    }
    self
  }

  /// The arithmetic behind the line, for the hover: "roll 7 + skill 4 = 11
  /// vs 8". Never part of the sentence.
  #[must_use]
  pub fn rolled(mut self, arithmetic: String) -> EffectMsg {
    if let EffectMsg::Message { roll, .. } = &mut self {
      *roll = Some(arithmetic);
    }
    self
  }

  /// How the check came out: a tick or a cross against the line.
  #[must_use]
  pub fn resolved(mut self, succeeded: bool) -> EffectMsg {
    if let EffectMsg::Message { succeeded: field, .. } = &mut self {
      *field = Some(succeeded);
    }
    self
  }

  /// The sentence as the client draws it, with the ships put back into it.
  ///
  /// Tests read a result the way a player does rather than asserting on a
  /// string with `%s` in it -- and in doing so they check that every
  /// placeholder has a ship to fill it, which a bare string assertion cannot.
  #[must_use]
  pub fn rendered(&self) -> String {
    let EffectMsg::Message {
      content,
      ship,
      target,
      contact,
      ..
    } = self
    else {
      return String::new();
    };
    let mut out = content.replace("%s", &ship.name);
    if let Some(target) = target {
      out = out.replace("%t", &target.name);
    }
    if let Some(contact) = contact {
      out = out.replace("%c", &contact.name);
    }
    out
  }

  /// Stamp the teams on every ship this message names.
  ///
  /// Called once per round against a roster taken before anything was shot to
  /// pieces, so a ship that died still reports in its own colour.
  pub fn colour_from(&mut self, teams: &HashMap<String, Option<Team>>) {
    if let EffectMsg::Message {
      ship, target, contact, ..
    } = self
    {
      for named in [Some(ship), target.as_mut(), contact.as_mut()].into_iter().flatten() {
        if let Some(team) = teams.get(&named.name) {
          named.team = *team;
        }
      }
    }
  }
}

impl Display for EffectMsg {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{self:?}")
  }
}

pub type ShipDesignTemplateMsg = HashMap<String, ShipDesignTemplate>;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct EngineerActionResult {
  pub ship_name: String,
  /// The engineer action that was evaluated. Carries the same `OverloadDrive`,
  /// `OverloadPlant`, or `Repair { system }` shape as the queued `ShipAction`
  /// so the FE can route it through the existing action union.
  pub action: ShipAction,
  pub success: bool,
  pub check: u8,
  pub target: u8,
  pub message: String,
  /// The arithmetic behind the check, for the hover: "roll 5 DM -1 (damage -1)
  /// = 4 vs 8". `None` for a refusal, which never got as far as dice.
  pub roll: Option<String>,
  pub critical_failure: bool,
}

/// Captain hits the "Captain Action" button → server rolls the leadership
/// check immediately and stores the resulting points on the ship until end
/// of turn.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, TS)]
pub struct CaptainActionMsg {
  pub ship_name: String,
}

/// Result of a `CaptainAction` request: the rolled effect (2d6 + leadership − 8).
/// `points <= 0` means the captain cannot inspire any tasks this turn.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, TS)]
pub struct CaptainActionResult {
  pub ship_name: String,
  pub points: i16,
  pub message: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, TS)]
pub enum Role {
  General = 0,
  Pilot,
  Sensors,
  Gunner,
  Engineer,
  Observer,
  Captain,
  /// A team's commander: every ship on one team, from the referee's screen
  /// cut down to that team. Holds those ships (`ChangeRole::ships`) and
  /// says Ready for them all.
  FleetCommand,
  /// A squadron's commander: Fleet Command cut down to one squadron. Holds
  /// its ships and says Ready for them, and may also be the captain of one
  /// of them, the flagship (`ChangeRole::ship`), like an admiral aboard.
  SquadronCommand,
}

/// Whether a player with these roles runs the table: holds no ship and is
/// neither watching nor commanding a team. The ship decides, not the role --
/// a referee may take a single station to cut their screen down and is still
/// the referee. Matches `isReferee` on the client.
#[must_use]
pub fn is_referee(roles: &[Role], holds_ships: bool) -> bool {
  !holds_ships
    && !roles
      .iter()
      .any(|role| matches!(role, Role::Observer | Role::FleetCommand | Role::SquadronCommand))
}

#[serde_as]
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, Clone, TS)]
pub struct UserData {
  pub display_name: String,
  /// Whether this player has said they are done for the round. Cleared for
  /// everyone when the round advances. The referee has no use for it -- they
  /// are the one waiting -- but it costs nothing to carry.
  #[serde(default)]
  pub ready: bool,
  /// Every station this player is working. One entry for a single role,
  /// several for a player covering more than one seat on a small crew, and
  /// `General` for all of them.
  pub roles: Vec<Role>,
  #[ts(optional)]
  pub ship: Option<String>,
  /// Further ships this player answers for, beyond `ship`. Absent for a
  /// player at one console.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ships: Vec<String>,
}

/// Convert an email address to the display name used on the wire. We trim the
/// domain (`@example.com`) so only the local part is surfaced to other players.
/// Server-side records and logs continue to use the full email.
#[must_use]
pub fn email_to_display_name(email: &str) -> String {
  email.split('@').next().unwrap_or(email).to_string()
}

#[serde_as]
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, Clone, TS)]
pub struct ChangeRole {
  /// The stations to take. Accepted as either a list under `roles` or, from a
  /// client written before roles were a set, a single name under `role`, so
  /// the two halves of a deploy cannot race each other.
  #[serde(alias = "role", deserialize_with = "one_or_many_roles")]
  pub roles: Vec<Role>,
  /// The ship whose console this player is at.
  #[ts(optional)]
  pub ship: Option<String>,
  /// Every further ship this connection answers for: a team's commander, or
  /// the AI service crewing a whole side on one connection. One ready flag
  /// covers them all. Absent means only `ship`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ships: Vec<String>,
}

/// A role list, or a bare role that reads as a list of one.
fn one_or_many_roles<'de, D>(deserializer: D) -> Result<Vec<Role>, D::Error>
where
  D: serde::Deserializer<'de>,
{
  #[derive(Deserialize)]
  #[serde(untagged)]
  enum OneOrMany {
    One(Role),
    Many(Vec<Role>),
  }
  Ok(match OneOrMany::deserialize(deserializer)? {
    OneOrMany::One(role) => vec![role],
    OneOrMany::Many(roles) => roles,
  })
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, TS)]
pub struct JoinScenarioMsg {
  pub scenario_name: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, TS)]
pub struct ScenariosMsg {
  /// List of current scenarios by unique id (string) and the template name (as appears in the templates field)
  pub current_scenarios: Vec<(String, String)>,
  /// List of templates by actual name (filename) and metadata (display name and description).
  pub templates: Vec<(String, MetaData)>,
  /// Whether this server has an AI service to crew ships. Without one, the
  /// new-game screen offers no AI sides: a ship handed to the AI would only
  /// sit there. Says the service is configured, not that it is up; Cloud
  /// Run starts it on the first call.
  #[serde(default)]
  pub ai_crews: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, TS)]
pub struct CreateScenarioMsg {
  pub name: String,
  pub scenario: String,
  /// The ships the AI crews, chosen on the new-game screen; every other ship
  /// is crewed by people. Absent, the scenario file's choice stands.
  #[serde(default)]
  #[ts(optional = nullable)]
  pub ai_ships: Option<Vec<String>>,
}

/// Save the player's current scenario to the configured scenario directory
/// (local FS or `gs://...`). `name` is the on-disk filename (basename; server
/// appends `.json` if missing) and is what existence/ownership checks key off.
/// `display_name` is the human-readable label that lands in the file's
/// `metadata.name`. Server-side handler validates the filename, checks
/// ownership of any existing scenario at that path, and refuses to clobber
/// without `force_overwrite`. See `Error("SCENARIO_EXISTS")` and
/// `Error("NOT_OWNER:<email>")` for the discriminable failure responses.
#[derive(Serialize, Deserialize, Debug, Clone, TS)]
pub struct SaveScenarioMsg {
  pub name: String,
  pub display_name: String,
  pub description: String,
  pub force_overwrite: bool,
}

/*
 * Vec3asVec exists to allow us to serialize and deserialize Vec3 consistently with Javascript.  That is, as a \[f64;3\] rather than as a struct
 * with named elements x, y, and z.  i.e. [0.0, 0.0, 0.0] instead of [x: 0.0, y:0.0, z:0.0]
 */
serde_with::serde_conv!(
    pub Vec3asVec,
    Vec3,
    |v: &Vec3| [v.x, v.y, v.z],
    |value: [f64; 3]| -> Result<_, std::convert::Infallible> {
        Ok(Vec3 {
            x: value[0],
            y: value[1],
            z: value[2],
        })
    }
);

// Read once off the wire and matched on, so the biggest variant's size is of
// no account.
#[allow(clippy::large_enum_variant)]
#[derive(Serialize, Deserialize, Debug, IntoStaticStr, TS)]
pub enum RequestMsg {
  Login(LoginMsg),
  ServiceLogin(ServiceLoginMsg),
  Register(LoginMsg),
  AddShip(AddShipMsg),
  AddPlanet(AddPlanetMsg),
  Remove(RemoveEntityMsg),
  RenameEntity(RenameEntityMsg),
  SetPlan(SetPlanMsg),
  PlotCourse(PlotCourseMsg),
  SetPilotActions(SetPilotActions),
  SetShipEmissions(SetShipEmissions),
  SetSoftwareRunning(SetSoftwareRunning),
  SetShipTeam(SetShipTeam),
  SetDisguise(SetDisguise),
  SetSquadron(SetSquadron),
  RenameSquadron(RenameSquadron),
  SetShipController(SetShipController),
  SetOrders(SetOrders),
  SetAiReport(SetAiReport),
  SetRole(ChangeRole),
  ModifyActions(ShipActionMsg),
  CaptainAction(CaptainActionMsg),
  /// The referee bringing a ship held in reserve into play, now.
  ReleaseReserve(String),
  /// Set or clear where the camera starts when the scenario is opened.
  SetOpeningView(Option<OpeningView>),
  /// A player saying their orders for this round are in, or taking it back.
  SetReady(bool),
  /// Stop the rounds advancing on their own, or let them go again: sent
  /// while a player's screen says the game is over and asks what next.
  HoldRounds(bool),
  Update,
  JoinScenario(JoinScenarioMsg),
  CreateScenario(CreateScenarioMsg),
  SaveScenario(SaveScenarioMsg),
  EntitiesRequest,
  DesignTemplateRequest,
  Exit,
  Reset,
  Logout,
  Ping,
  ValidateSession,
  Quit,
}

impl RequestMsg {
  /// Whether this request acts on the game the player is in, and so has no
  /// meaning before they join one.
  ///
  /// # Returns
  /// `true` if the request must be refused outside a game. `false` if it needs
  /// no game, or if its handler gives its own answer when there isn't one.
  #[must_use]
  pub fn needs_game(&self) -> bool {
    match self {
      RequestMsg::AddShip(_)
      | RequestMsg::AddPlanet(_)
      | RequestMsg::Remove(_)
      | RequestMsg::RenameEntity(_)
      | RequestMsg::SetPlan(_)
      | RequestMsg::PlotCourse(_)
      | RequestMsg::SetPilotActions(_)
      | RequestMsg::SetShipEmissions(_)
      | RequestMsg::SetSoftwareRunning(_)
      | RequestMsg::SetShipTeam(_)
      | RequestMsg::SetDisguise(_)
      | RequestMsg::SetSquadron(_)
      | RequestMsg::RenameSquadron(_)
      | RequestMsg::SetShipController(_)
      | RequestMsg::SetOrders(_)
      | RequestMsg::SetAiReport(_)
      | RequestMsg::ModifyActions(_)
      | RequestMsg::CaptainAction(_)
      | RequestMsg::Update
      | RequestMsg::EntitiesRequest
      | RequestMsg::Reset => true,
      RequestMsg::Login(_)
      | RequestMsg::ServiceLogin(_)
      | RequestMsg::Register(_)
      | RequestMsg::SetRole(_)
      | RequestMsg::ReleaseReserve(_)
      | RequestMsg::SetOpeningView(_)
      | RequestMsg::SetReady(_)
      | RequestMsg::HoldRounds(_)
      | RequestMsg::JoinScenario(_)
      | RequestMsg::CreateScenario(_)
      | RequestMsg::SaveScenario(_)
      | RequestMsg::DesignTemplateRequest
      | RequestMsg::Exit
      | RequestMsg::Logout
      | RequestMsg::Ping
      | RequestMsg::ValidateSession
      | RequestMsg::Quit => false,
    }
  }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, TS)]
pub struct ScenarioLoadErrorMsg {
  pub filename: String,
  pub error: String,
}

#[derive(Serialize, Deserialize, Debug, TS)]
pub enum ResponseMsg {
  AuthResponse(AuthResponse),
  DesignTemplateResponse(ShipDesignTemplateMsg),
  // Boxed: the game's state is by far the largest response, and every
  // other message would otherwise be as big as it.
  EntityResponse(Box<Entities>),
  Course(Box<CourseMsg>),
  Effects(EffectsMsg),
  Users(Vec<UserData>),
  Scenarios(ScenariosMsg),
  // Sent only to the owner of one or more scenario files that failed to
  // load on the server side. Surfaced post-login so the user knows their
  // file is broken instead of silently disappearing from the picker.
  ScenarioLoadErrors(Vec<ScenarioLoadErrorMsg>),
  JoinedScenario(String),
  /// Whether AI crews can be used in the game just created or joined. The
  /// client shows no AI controls when they cannot.
  AiCrews(bool),
  ScenarioSaved(String),
  CaptainActionResult(CaptainActionResult),
  SimpleMsg(String),
  // LogoutResponse is a faux message never sent back.  However,
  // it allows us to signal between the message handling layer and the connection
  // layer that we just dropped this connection.
  #[ts(skip)]
  LogoutResponse,
  PleaseLogin,
  Pong,
  Error(String),
}

#[cfg(test)]
mod tests {
  use crate::action::ShipAction;
  use crate::ship::ShipDesignTemplate;

  use super::*;
  use crate::crew::Skills;
  use cgmath::Zero;
  use serde_json::json;
  use test_log::test;

  #[test(tokio::test)]
  async fn test_add_ship_msg() {
    let default_template_name = ShipDesignTemplate::default().name;

    let msg = AddShipMsg {
      name: "ship1".to_string(),
      position: Vec3::zero(),
      velocity: Vec3::zero(),
      design: default_template_name.clone(),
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
    let json = json!({
        "name": "ship1",
        "position": [0.0, 0.0, 0.0],
        "velocity": [0.0, 0.0, 0.0],
        "design": "Buccaneer"
    });

    let json_str = serde_json::to_string(&msg).unwrap();
    assert_eq!(json_str, json.to_string());
  }

  #[test(tokio::test)]
  async fn test_add_ship_with_crew_msg() {
    let default_template_name = ShipDesignTemplate::default().name;
    let mut crew = Crew::new();
    crew.set_skill(Skills::Pilot, 2);
    crew.set_skill(Skills::EngineeringJump, 3);
    let msg = AddShipMsg {
      name: "ship1".to_string(),
      position: Vec3::zero(),
      velocity: Vec3::zero(),
      design: default_template_name.clone(),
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
    };
    let json = json!({
        "name": "ship1",
        "position": [0.0, 0.0, 0.0],
        "velocity": [0.0, 0.0, 0.0],
        "design": "Buccaneer",
        "crew": {
            "pilot": 2,
            "sensors":[],"engineers":[{"jump":3}],
            "gunnery": []
        }
    });

    let json_str = serde_json::to_string(&msg).unwrap();
    assert_eq!(json_str, json.to_string());
  }

  #[test(tokio::test)]
  async fn test_add_planet_msg() {
    let msg = AddPlanetMsg {
      name: "planet1".to_string(),
      position: Vec3::zero(),
      color: "blue".to_string(),
      primary: None,
      radius: 6.371e6,
      mass: 5.972e24,
      visual_effects: vec![PlanetVisualEffect::AtmosphereRing, PlanetVisualEffect::AnimatedClouds],
    };
    let json = json!({
        "name": "planet1",
        "position": [0.0, 0.0, 0.0],
        "color": "blue",
        "primary": null,
        "radius": 6.371e6,
        "mass": 5.972e24,
        "visual_effects": ["AtmosphereRing", "AnimatedClouds"]
    });

    let json_str = serde_json::to_string(&msg).unwrap();
    assert_eq!(json_str, json.to_string());
  }

  #[test]
  fn test_add_planet_msg_deserialize_scientific_notation() {
    // Test deserializing AddPlanetMsg with mass as a string in scientific notation
    let json_str = r#"{"name":"planet1","position":[0.0,0.0,0.0],"color":"blue","primary":null,"radius":6.371e6,"mass":"5.972e24","visual_effects":[]}"#;
    let result: Result<AddPlanetMsg, _> = serde_json::from_str(json_str);
    assert!(
      result.is_ok(),
      "Failed to deserialize AddPlanetMsg with mass in scientific notation string"
    );
    let msg = result.unwrap();
    // Bit-equal comparison: both values flow through f64::from_str, so they
    // must produce the same bit pattern. Using to_bits() also sidesteps
    // clippy::float_cmp without weakening the assertion.
    assert_eq!(msg.mass.to_bits(), 5.972e24_f64.to_bits());
  }

  /// The wire form of a course request, one for each mode on the helm, as
  /// the front end writes it.
  #[test_log::test]
  fn plot_course_msg_round_trips_every_order() {
    let cases = [
      (
        PlotCourseMsg {
          ship: "ship1".to_string(),
          target: Some(CourseTarget::Entity("Earth".to_string())),
          grav_comp_off: false,
          order: CourseOrder::Navigate {
            standoff: Some(2.0e6),
            overrides: TargetOverrides {
              velocity: Some(Vec3::new(10.0, 20.0, 30.0)),
              ..TargetOverrides::default()
            },
          },
        },
        json!({"ship": "ship1", "target": {"Entity": "Earth"},
               "order": {"Navigate": {"standoff": 2.0e6, "overrides": {"velocity": [10.0, 20.0, 30.0]}}}}),
      ),
      (
        PlotCourseMsg {
          ship: "ship1".to_string(),
          target: Some(CourseTarget::Point(Vec3::new(1.0, 2.0, 3.0))),
          grav_comp_off: false,
          order: CourseOrder::Toward { thrust: Some(2.0) },
        },
        json!({"ship": "ship1", "target": {"Point": [1.0, 2.0, 3.0]}, "order": {"Toward": {"thrust": 2.0}}}),
      ),
      (
        PlotCourseMsg {
          ship: "ship1".to_string(),
          target: Some(CourseTarget::Entity("Raider".to_string())),
          grav_comp_off: false,
          order: CourseOrder::Away { thrust: None },
        },
        json!({"ship": "ship1", "target": {"Entity": "Raider"}, "order": {"Away": {}}}),
      ),
      (
        PlotCourseMsg {
          ship: "ship1".to_string(),
          target: None,
          grav_comp_off: false,
          order: CourseOrder::Stop,
        },
        json!({"ship": "ship1", "order": "Stop"}),
      ),
      (
        PlotCourseMsg {
          ship: "ship1".to_string(),
          target: Some(CourseTarget::JumpShadow),
          grav_comp_off: false,
          order: CourseOrder::Toward { thrust: None },
        },
        json!({"ship": "ship1", "target": "JumpShadow", "order": {"Toward": {}}}),
      ),
      (
        PlotCourseMsg {
          ship: "ship1".to_string(),
          target: None,
          grav_comp_off: false,
          order: CourseOrder::Manual {
            acceleration: Vec3::new(-9.807, 0.0, 0.0),
          },
        },
        json!({"ship": "ship1", "order": {"Manual": {"acceleration": [-9.807, 0.0, 0.0]}}}),
      ),
    ];
    for (msg, json) in cases {
      assert_eq!(serde_json::to_value(&msg).unwrap(), json);
      assert_eq!(serde_json::from_value::<PlotCourseMsg>(json).unwrap(), msg);
    }
  }

  #[test_log::test]
  fn test_serialize_effect_msg() {
    let msg = EffectMsg::ShipImpact {
      target: "test_ship".to_string(),
      position: Vec3::zero(),
    };
    let json = json!({
        "kind" : "ShipImpact",
        "target" : "test_ship",
        "position": [0.0, 0.0, 0.0]
    });

    let json_str = serde_json::to_string(&msg).unwrap();
    assert_eq!(json_str, json.to_string());

    // A message names its ships rather than spelling them into the sentence,
    // and carries the side each was on so the line keeps its colours after
    // the ship is gone.
    let msg = EffectMsg::about(
      "Vanguard",
      MessageCategory::Damage,
      "%s takes 2 points to the hull from %t.".to_string(),
    )
    .at("Raider")
    .rolled("roll 9 + gunner 2 = 11 vs 8".to_string())
    .resolved(true);
    let json = json!({
        "kind" : "Message",
        "content" : "%s takes 2 points to the hull from %t.",
        "category" : "Damage",
        "ship" : { "name" : "Vanguard" },
        "target" : { "name" : "Raider" },
        "roll" : "roll 9 + gunner 2 = 11 vs 8",
        "succeeded" : true
    });

    let json_str = serde_json::to_string(&msg).unwrap();
    assert_eq!(json_str, json.to_string());

    let msg = EffectMsg::ExhaustedMissile { position: Vec3::zero() };
    let json = json!({
        "kind" : "ExhaustedMissile",
        "position": [0.0, 0.0, 0.0]
    });

    let json_str = serde_json::to_string(&msg).unwrap();
    assert_eq!(json_str, json.to_string());
  }

  #[test_log::test]
  fn test_serialize_fire_actions_msg() {
    let msg = vec![
      (
        "ship1".to_string(),
        vec![ShipAction::FireAction {
          weapon_id: 0,
          target: "ship2".to_string(),
          called_shot_system: None,
          firing_kind: None,
          salvo_size: None,
          warhead: None,
          fire_control_dm: 0,
          computer_fired: false,
        }],
      ),
      (
        "ship2".to_string(),
        vec![ShipAction::FireAction {
          weapon_id: 1,
          target: "ship1".to_string(),
          called_shot_system: None,
          firing_kind: None,
          salvo_size: None,
          warhead: None,
          fire_control_dm: 0,
          computer_fired: false,
        }],
      ),
    ];
    let json = json!([
        [
            "ship1", [
                { "FireAction" : {
                    "weapon_id": 0,
                    "target": "ship2"
                }}
            ]
        ],
        [
            "ship2", [
                { "FireAction" : {
                    "weapon_id": 1,
                    "target": "ship1"
                }}
            ]
        ]
    ]);

    let json_str = serde_json::to_string(&msg).unwrap();
    assert_eq!(json_str, json.to_string());
  }

  #[test]
  fn test_login_msg() {
    // Test with code present
    let msg_with_code = LoginMsg {
      code: "auth_code_123".to_string(),
    };

    let expected_json_with_code = json!({
        "code": "auth_code_123"
    });

    let serialized = serde_json::to_string(&msg_with_code).unwrap();
    assert_eq!(serialized, expected_json_with_code.to_string());

    // Test deserialization with code
    let json_str = r#"{"code": "auth_code_123"}"#;
    let deserialized: LoginMsg = serde_json::from_str(json_str).unwrap();
    assert_eq!(deserialized.code, "auth_code_123".to_string());
  }
}
