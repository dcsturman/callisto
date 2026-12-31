// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(
  clippy::unwrap_used,
  clippy::expect_used,
  clippy::wildcard_enum_match_arm,
  clippy::iter_over_hash_type,
  clippy::clone_on_ref_ptr,
  clippy::redundant_clone
)]
#![allow(clippy::elidable_lifetime_names)]

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::fmt::{Debug, Display, Formatter, Result as FmtResult};
use std::hash::BuildHasher;
use std::sync::{Arc, RwLock};

use cgmath::{InnerSpace, Zero};
use derivative::Derivative;
use once_cell::sync::OnceCell;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, skip_serializing_none};

use crate::combat::SandCloud;
use crate::software::{Software, SoftwareKind};
use crate::warhead::Warhead;
use strum::IntoEnumIterator;
use strum_macros::{EnumIter, FromRepr};
use ts_rs::TS;

use futures::stream::{self, StreamExt};

use crate::computer::MAX_ACCEL_WIGGLE_ROOM;
use crate::crew::Crew;
use crate::disguise::{same_share, Disguise};
use crate::entity::{Entity, UpdateAction, Vec3, DEFAULT_ACCEL_DURATION, DELTA_TIME, DELTA_TIME_F64, G};
use crate::gravity::{self, Body, Landed};
use crate::payloads::Vec3asVec;
use crate::{debug, error, info, warn};
use crate::{list_local_or_cloud_dir, read_local_or_cloud_file, MAX_CONCURRENT_DIR_FILE_READS};

/// Directory holding one ship-design JSON file per design. Mirrors the
/// scenarios layout: each file is a self-contained `ShipDesignTemplate`
/// (object, not array). Adding/changing a file triggers a watcher reload
/// and the new design is merged into the global registry. Removing a file
/// is intentionally harmless — the in-memory copy persists so any in-flight
/// scenario that references the design keeps working.
pub const DEFAULT_SHIP_TEMPLATES_DIR: &str = "./ship_templates/";

pub type ShipTemplateTable = HashMap<String, Arc<ShipDesignTemplate>>;
type SharedShipTemplateTable = Arc<ShipTemplateTable>;

pub static SHIP_TEMPLATES: OnceCell<RwLock<SharedShipTemplateTable>> = OnceCell::new();

std::thread_local! {
  static DESERIALIZING_SHIP_TEMPLATES: RefCell<Option<SharedShipTemplateTable>> = const { RefCell::new(None) };
}

struct ShipTemplateDeserializationGuard(Option<SharedShipTemplateTable>);

impl Drop for ShipTemplateDeserializationGuard {
  fn drop(&mut self) {
    DESERIALIZING_SHIP_TEMPLATES.with(|templates| {
      *templates.borrow_mut() = self.0.take();
    });
  }
}

/// Replace the current global ship-template snapshot.
///
/// # Panics
///
/// Panics if the write lock is poisoned.
pub fn replace_ship_templates<S>(templates: HashMap<String, Arc<ShipDesignTemplate>, S>)
where
  S: BuildHasher,
{
  let templates = Arc::new(templates.into_iter().collect::<ShipTemplateTable>());
  let templates_lock = SHIP_TEMPLATES.get_or_init(|| RwLock::new(templates.clone()));
  *templates_lock
    .write()
    .expect("(replace_ship_templates) Unable to update ship templates") = templates;
}

/// Merge the supplied templates into the current global snapshot. Existing
/// entries with the same name are overwritten by the new ones. Entries that
/// are NOT present in the new map are preserved — this is the intended
/// reload semantics so that a removed-on-disk design doesn't disappear
/// from memory while an active scenario may still be referencing it.
///
/// # Panics
///
/// Panics if the write lock is poisoned.
pub fn merge_ship_templates<S>(new_templates: HashMap<String, Arc<ShipDesignTemplate>, S>)
where
  S: BuildHasher,
{
  let merged: ShipTemplateTable = match SHIP_TEMPLATES.get() {
    Some(lock) => {
      let existing = lock
        .read()
        .expect("(merge_ship_templates) Unable to read existing ship templates")
        .clone();
      let mut merged: ShipTemplateTable = (*existing).clone();
      for (name, template) in new_templates {
        merged.insert(name, template);
      }
      merged
    }
    None => new_templates.into_iter().collect(),
  };
  let merged_arc = Arc::new(merged);
  let lock = SHIP_TEMPLATES.get_or_init(|| RwLock::new(merged_arc.clone()));
  *lock.write().expect("(merge_ship_templates) Unable to update ship templates") = merged_arc;
}

/// Copies every ship design, for sending to a client.
///
/// These are the designs loaded now, not the ones a game was started with: the
/// client offers them for new ships, so it needs any added since.
///
/// # Returns
/// The designs, by name.
///
/// # Panics
/// Panics if the designs have not been loaded, or their lock is broken.
#[must_use]
pub fn get_designs() -> HashMap<String, ShipDesignTemplate> {
  get_ship_templates_snapshot()
    .iter()
    .map(|(name, design)| (name.clone(), design.as_ref().clone()))
    .collect()
}

/// Return the current global ship-template snapshot.
///
/// # Panics
///
/// Panics if ship templates have not been initialized yet or if the read lock is poisoned.
#[must_use]
pub fn get_ship_templates_snapshot() -> SharedShipTemplateTable {
  SHIP_TEMPLATES
    .get()
    .expect("(get_ship_templates_snapshot) Ship templates not loaded")
    .read()
    .expect("(get_ship_templates_snapshot) Unable to read ship templates")
    .clone()
}

#[must_use]
pub fn get_ship_template(name: &str) -> Option<Arc<ShipDesignTemplate>> {
  get_ship_templates_snapshot().get(name).cloned()
}

pub(crate) fn with_ship_templates_for_deserialization<T, F>(
  ship_templates: Arc<HashMap<String, Arc<ShipDesignTemplate>>>, callback: F,
) -> T
where
  F: FnOnce() -> T,
{
  let previous_templates = DESERIALIZING_SHIP_TEMPLATES.with(|templates| templates.replace(Some(ship_templates)));
  let _reset_guard = ShipTemplateDeserializationGuard(previous_templates);
  callback()
}

fn get_ship_template_for_deserialization(name: &str) -> Option<Arc<ShipDesignTemplate>> {
  DESERIALIZING_SHIP_TEMPLATES
    .with(|templates| templates.borrow().as_ref().and_then(|snapshot| snapshot.get(name).cloned()))
    .or_else(|| get_ship_template(name))
}

/// What one ship did to another in a round, kept on the ship it was done
/// to (`Ship::taken`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Taken {
  /// Attacks that got as far as a roll.
  pub attacks: u32,
  pub hits: u32,
  /// Hull lost to those hits, criticals' own hull damage included.
  pub hull: u32,
  pub criticals: u32,
  /// Missiles of the attacker's that point defence stopped short.
  pub intercepted: u32,
  /// The attacker's missiles and torpedoes, a tally for each kind and age.
  pub missiles: Vec<MissileTally>,
}

/// What became this round of one attacker's missiles of one type and age, all
/// aimed at one ship.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissileTally {
  pub kind: WeaponType,
  pub warhead: Warhead,
  /// Rounds since they were launched: 0 for this round's.
  pub rounds_ago: u32,
  pub launched: u32,
  pub jammed: u32,
  pub hits: u32,
}

#[skip_serializing_none]
#[serde_as]
#[derive(Derivative)]
#[derivative(PartialEq, Debug)]
#[derive(Serialize, Deserialize, Clone, TS)]
#[allow(clippy::struct_excessive_bools)]
pub struct Ship {
  name: String,
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  position: Vec3,
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  velocity: Vec3,
  pub plan: FlightPlan,

  #[serde_as(as = "TemplateNameOnly")]
  #[derivative(PartialEq = "ignore")]
  #[derivative(Debug(format_with = "format_ship_template_name_only"))]
  #[ts(as = "String")]
  pub design: Arc<ShipDesignTemplate>,

  /// Per-ship armament.  `None` means "use the design's weapons", which is what
  /// every pre-existing scenario deserializes to and what we store whenever a
  /// client omits the field.  Read it through [`Ship::weapons`], never directly.
  #[serde(default)]
  #[ts(optional)]
  weapons: Option<Vec<Weapon>>,

  #[serde(default)]
  pub current_hull: u32,
  #[serde(default)]
  pub current_armor: u32,
  #[serde(default)]
  pub current_power: u32,
  #[serde(default)]
  pub current_maneuver: u8,
  #[serde(default)]
  pub current_jump: u8,
  #[serde(default)]
  pub current_fuel: u32,
  #[serde(default)]
  pub current_crew: u32,
  #[serde(default)]
  pub current_sensors: Sensors,

  /// The ship's computer Bandwidth, as reduced by bridge crits.
  ///
  /// TODO: implement computer software. Nothing runs on the computer yet, so
  /// this is only ever spent by a sensor hand-off (one point at each end) and
  /// there is no notion of *available* Bandwidth distinct from the rating.
  /// Once software exists, both the maximum and what is left should reach the
  /// client and be shown on the ship's display; until then they are always the
  /// same number and showing it would tell a player nothing.
  #[serde(default)]
  pub current_computer: u32,
  #[serde(default)]
  pub active_weapons: Vec<bool>,

  #[derivative(PartialEq = "ignore")]
  #[serde(default)]
  pub sensor_locks: Vec<String>,

  /// The ships this one currently detects.
  ///
  /// Directional: A having a contact on B says nothing about whether B has one
  /// on A, which is what lets stealth work at all. Sticky once established -
  /// High Guard p. 77, "after initial contact, sensor detection is maintained
  /// under most circumstances" - so it is dropped only by losing a stealthed
  /// target across a range band or by the range opening past Distant.
  ///
  /// A sensor lock requires a contact, and more broadly nothing can be done to
  /// a ship that is not detected. Omitted from the wire when empty.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub contacts: Vec<String>,

  /// Whether the ship is running active radar/lidar.
  ///
  /// Active sensors are what let a sensop pinpoint another ship at all: High
  /// Guard p. 77, "attempting to locate a ship with this level of accuracy
  /// requires the use of active sensors". They also announce the ship, handing
  /// anyone looking for it DM+2 on the Initial Detection table.
  ///
  /// Running dark keeps the contacts already held - detection "is maintained
  /// under most circumstances" - but acquires nothing new and cannot lock.
  #[serde(default = "default_true", skip_serializing_if = "is_true")]
  pub active_sensors: bool,

  /// Whether the ship is radiating on RF: transponder, radio comms, or both.
  ///
  /// High Guard's row is "transponder **or** radio comms" at +6 — the single
  /// largest modifier on the detection table — so the two are one flag. A
  /// merchant squawking its transponder because it believes all is well, and a
  /// stealth ship breaking silence to warn a team-mate, are the same emission
  /// as far as anyone hunting them is concerned.
  ///
  /// Defaults to **off**. RAW expects transponders on in civilised space, but
  /// this is the largest row on the detection table by some margin, and a ship
  /// left transmitting by accident is simply found — which would quietly undo
  /// stealth for any scenario whose author did not think about it. Defaulting
  /// off means a scenario opts into the noise deliberately, which is the safer
  /// direction for a switch this loud. Scenario builders can turn it on per
  /// ship when adding one.
  ///
  /// Receiving a transmission does not set this. Listening is passive; only
  /// sending gives you away.
  #[serde(default, skip_serializing_if = "is_false")]
  pub transmitting: bool,

  /// Whether this ship is sharing its sensor picture with its team.
  ///
  /// A hand-off is automatic in RAW — it needs no check and no action, only a
  /// point of computer Bandwidth at each end — so this is a standing setting
  /// rather than something the sensop does each round.
  ///
  /// Sharing means transmitting, so turning this on forces `transmitting` on
  /// and holds it there: a ship cannot pass its contacts to anyone while
  /// running silent. Turning it off releases the flag but does not switch it
  /// back off, since the crew may want to stay lit for other reasons.
  #[serde(default, skip_serializing_if = "is_false")]
  pub handoff_sensors: bool,

  /// Whether this ship's comms are being jammed this round.
  ///
  /// Transient: set by a successful `JamComms` and cleared at the end of the
  /// round, so it never reaches the wire or a saved scenario. While it is set
  /// the ship can neither send nor receive a sensor hand-off — jamming stops
  /// communication, and a hand-off is communication.
  #[derivative(PartialEq = "ignore")]
  #[serde(skip)]
  pub comms_jammed: bool,

  /// Which side this ship is on, if any.
  ///
  /// Unaligned by default, and omitted from the wire when unset, so nothing
  /// built before teams existed changes. Nothing enforces it yet — it colours
  /// the display and will be what sensor hand-offs are shared along.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub team: Option<Team>,

  /// The squadron this ship flies in, by name, within her team: the unit
  /// orders are given to. At most [`MAX_SQUADRON`] ships share one. Omitted
  /// from the wire when unset, and cleared when she changes team.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub squadron: Option<String>,

  /// The crew aboard, or `None` when the scenario did not say.
  ///
  /// `None` means "take the design's", resolved by `fixup_current_values` on
  /// load -- which is why this is private and read through `get_crew`. Without
  /// the Option an omitted crew and a deliberately green one are the same JSON,
  /// and a design-level crew could never be overridden back down to zero.
  ///
  /// Always `Some` by the time it reaches a client.
  #[derivative(PartialEq = "ignore")]
  #[serde(default)]
  #[ts(as = "Crew", optional = false)]
  crew: Option<Crew>,

  /// The thrust the pilot has set aside for dodging, as an order that stands
  /// until they change it.
  #[derivative(PartialEq = "ignore")]
  #[serde(default)]
  dodge_thrust: u8,

  /// How much of that order has been used this round. Kept apart from the
  /// order itself: spending it used to eat the order, so a pilot who dodged
  /// two attacks stopped dodging -- that round and every round after -- until
  /// they noticed and typed the number in again. Per-round scratch, so it is
  /// neither saved nor sent.
  #[derivative(PartialEq = "ignore")]
  #[serde(skip)]
  dodge_spent: u8,

  /// She spent no Thrust and took no evasive action in the last round flown,
  /// which opens a ship under 2,000 tons to spinal fire (High Guard p. 34).
  /// Set as each round's movement is flown, so a ship fresh from a scenario
  /// has not yet held still. Written only when true.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "is_false")]
  pub held_still: bool,

  /// Another ship attacked her in the last round played, or launched missiles
  /// at her, whether or not anything hit. Written only when true.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "is_false")]
  pub under_fire: bool,

  /// Where she rests, when she is down on a body's surface. She moves with
  /// it until a plan lifts her off.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub landed: Option<Landed>,

  /// The pilot has turned the flight computer's safeties off: it will fly a
  /// course into a planet, and will not take the helm to avoid one. Written
  /// only when true.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "is_false")]
  pub safeties_off: bool,

  #[derivative(PartialEq = "ignore")]
  #[serde(default)]
  assist_gunners: bool,

  #[derivative(PartialEq = "ignore")]
  #[serde(default)]
  can_jump: bool,

  // Engineer action fields
  #[derivative(PartialEq = "ignore")]
  #[serde(skip_deserializing, default, skip_serializing_if = "is_zero_u8")]
  temporary_maneuver: u8,

  /// Rounds the overload has left to run, including this one. House rule: an
  /// overload lasts the Effect of the check in rounds, and an Effect of 0
  /// still buys one. Per-round scratch, so it is not saved.
  #[derivative(PartialEq = "ignore")]
  #[serde(skip_deserializing, default, skip_serializing_if = "is_zero_u8")]
  temporary_maneuver_rounds: u8,

  /// What an overloaded plant is making, as a multiplier on its rating.
  ///
  /// On the wire while it is not 1.0, so the engineer's power board can say
  /// where the extra came from rather than the supply figure quietly moving.
  #[derivative(PartialEq = "ignore")]
  #[serde(
    skip_deserializing,
    default = "default_power_multiplier",
    skip_serializing_if = "is_default_power_multiplier"
  )]
  temporary_power_multiplier: f32,

  /// Rounds the plant's overload has left, on the same house rule.
  #[derivative(PartialEq = "ignore")]
  #[serde(skip_deserializing, default, skip_serializing_if = "is_zero_u8")]
  temporary_power_rounds: u8,

  #[derivative(PartialEq = "ignore")]
  #[ts(optional)]
  last_repair_component: Option<ShipSystem>,

  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "is_zero_u8")]
  repair_bonus: u8,

  // Tracks whether engineer has taken an action this turn
  #[derivative(PartialEq = "ignore")]
  #[serde(skip_deserializing, default, skip_serializing_if = "is_false")]
  engineer_action_taken: bool,

  // Tracks whether the captain's Evade boost has already been consumed against
  // the FIRST attack on this ship this turn. Cleared by
  // `reset_temporary_bonuses`.
  //
  // Note the asymmetry: there is no `assist_gunner_boost_used` field. The
  // assist-gunner first-only check is local to `aim_fire_actions`, which
  // works through all of one attacker's weapons in a call, so a ship-level
  // flag is unnecessary there.
  #[derivative(PartialEq = "ignore")]
  #[serde(skip_deserializing, default, skip_serializing_if = "is_false")]
  evade_boost_used: bool,

  // Leadership points the captain rolled this turn. Set by the server when
  // the captain hits "Captain Action"; used as the round is played to
  // truncate the captain's queued boost list. Reset to 0 by
  // `reset_temporary_bonuses` so each turn requires a fresh roll.
  #[derivative(PartialEq = "ignore")]
  #[serde(skip_deserializing, default, skip_serializing_if = "is_zero_i16")]
  leadership_points: i16,

  // Whether the captain has rolled this turn. Lets the FE distinguish
  // "rolled and got 0" from "haven't rolled yet" without an extra option type.
  // Reset by `reset_temporary_bonuses`.
  #[derivative(PartialEq = "ignore")]
  #[serde(skip_deserializing, default, skip_serializing_if = "is_false")]
  leadership_rolled: bool,

  // Index by turning ShipSystem enum into usize.
  //
  // Read back as well as written: a client that reads the world -- the AI
  // service, which crews ships from what the server sends -- has to see a
  // ship's criticals, or it is told she is undamaged and never repairs her.
  // No client request carries a ship, and a scenario load clears them in
  // `fixup_current_values`, so a ship cannot be sent in already damaged.
  #[serde(default)]
  pub crit_level: [u8; 11],
  /// The state of each bridge station, indexed by `BridgeStation`. Omitted from
  /// the wire while every station works.
  #[serde(default, skip_serializing_if = "all_stations_working")]
  pub bridge_stations: [StationStatus; BridgeStation::COUNT],
  /// Systems the engineer has powered down, by [`PowerSystem`]. Freeing their
  /// draw is the point: a ship short of Power can shut a weapon off to keep
  /// flying.
  ///
  /// `None` when nothing has been said, as in a scenario file that leaves it
  /// out: loading then fills in the features the design starts with off. An
  /// empty list says that everything is on, so it is always written out.
  #[serde(default)]
  #[ts(optional)]
  offline: Option<Vec<PowerSystem>>,
  /// What her crew has set her holographic hull to show, whether or not it is
  /// running. Sent only to those who see through it.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub disguise: Option<Disguise>,
  /// Software aboard. The design's, plus anything a scenario added.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub software: Vec<Software>,
  /// Which of it is running. Bandwidth limits this, not what is installed:
  /// a ship can own more software than its computer can run at once, and
  /// choosing is the point.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub software_running: Vec<Software>,

  /// Basic ship systems running at half power, which High Guard p. 17 allows
  /// in an emergency. Uncomfortable, and the only way to find Power on a ship
  /// with nothing else to shut off.
  #[serde(default, skip_serializing_if = "is_false")]
  pub basic_power_halved: bool,

  /// How many times the engineer has overloaded the drive and the plant this
  /// fight. Each attempt after the first takes a cumulative DM-2 (Core
  /// Rulebook p. 171), cleared only by maintenance out of combat.
  #[serde(default, skip_serializing_if = "is_zero_u8")]
  pub overload_drive_attempts: u8,
  #[serde(default, skip_serializing_if = "is_zero_u8")]
  pub overload_plant_attempts: u8,

  /// What each critical hit took away, in the order it happened, with the
  /// system and the severity that did it. Repairing a system undoes its own
  /// damage from the end.
  ///
  /// Hull, armour, fuel, cargo and crew are not on here. None of them is
  /// repaired in flight: a hole is a hole, spent fuel is spent, and a repair
  /// does not heal anyone.
  ///
  /// Server-side bookkeeping: the client is told each system's severity and
  /// what the ship can currently do, which is all it can show. Kept off the
  /// wire and out of saved scenarios for that reason.
  #[serde(skip)]
  pub damage_log: Vec<(ShipSystem, u8, SystemDamage)>,
  #[serde(skip)]
  pub attack_dm: i32,
  #[serde(skip)]
  pub point_defense_list: Vec<(usize, u16)>,
  /// Everything this ship can shoot down this round, in pool points.
  ///
  /// Batteries contribute their Intercept (High Guard p. 40) and each queued
  /// gunner contributes the Effect of one check (Core Rulebook p. 171); the
  /// book totals them into a single pool, so this does too.  A missile costs
  /// one point and a torpedo two.
  ///
  /// Per-round scratch like `point_defense_list`, so it is not persisted.
  #[serde(skip)]
  pub point_defense_pool: u32,
  /// What this ship's repulsor bays will deflect this round.  Kept apart from
  /// `point_defense_pool` because a repulsor is not point defence: it deflects
  /// a torpedo as readily as a missile (High Guard p. 33), where point defence
  /// is halved against torpedoes (p. 39).  Per-round scratch, not persisted.
  #[serde(skip)]
  pub repulsor_pool: u32,
  /// What each of this ship's screens will take off the one attack it is
  /// angled at this round, index-aligned with the design's `screens`.  Rolled
  /// once at the start of resolution.  `None` is a screen nobody angles, or one
  /// already angled this round; `Some(0)` is one whose Gunner (screen) check
  /// failed, which is still angled at an attack and does nothing to it.
  /// Per-round scratch, so not persisted.
  #[serde(skip)]
  pub screen_pool: Vec<Option<u32>>,
  /// Damage the nuclear dampers she has turned on nuclear warheads this round
  /// can still take off them: see [`Ship::damp_nuclear`]. Per-round scratch, so
  /// not persisted.
  #[serde(skip)]
  pub damper_pool: u32,
  /// Whether a nuclear damper has worked against a nuclear warhead this round,
  /// which stops the radiation. Per-round scratch, so not persisted.
  #[serde(skip)]
  pub radiation_damped: bool,
  /// How much of `point_defense_pool` can't stop a bomb-pumped torpedo, for
  /// the DM-2 on point defence against one (High Guard p. 41). Per-round
  /// scratch, so not persisted.
  #[serde(skip)]
  pub bomb_pumped_penalty: u32,
  /// The sand she has left this round after the direct fire, for bomb-pumped
  /// torpedoes, the last thrown first. Per-round scratch, so not persisted.
  #[serde(skip)]
  pub sand_left: Vec<SandCloud>,
  /// Power currently suppressed by ion hits.
  ///
  /// Ion weapons deal no lasting harm -- the Power comes back when the effect
  /// lapses -- so this is tracked apart from `current_power` rather than
  /// subtracted from it.  Keeping them separate means a repair cannot
  /// accidentally "fix" an ion hit, and an ion hit cannot mask real damage.
  ///
  /// Omitted from the wire when zero, so a ship nobody has shot with an ion
  /// cannon serializes exactly as it did before ion existed.
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub ion_power_loss: u32,
  /// Bandwidth an ion hit is currently suppressing.
  ///
  /// House rule: an ion hit spills into the computer as well as the power
  /// plant, taking a tenth of its damage off Bandwidth for as long as the
  /// Power loss lasts. See FAQ.md -- it is what gives a hardened (/fib)
  /// computer something to be hardened against, since the book's own
  /// protection is an allocation of Power a computer never draws.
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub ion_bandwidth_loss: u32,
  /// Rounds of ion suppression still to run, for the hit that lasts longest.
  /// Zero means none.
  #[serde(default, skip_serializing_if = "is_zero_u8")]
  pub ion_rounds: u8,
  /// The ion hits still running, added up by the time they have left. The three
  /// fields above are the totals.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  ion_losses: Vec<IonLoss>,
  /// The hits made this round, which take their Power from the next one on.
  #[serde(skip)]
  ion_hits: Vec<IonLoss>,
  /// Missiles, torpedoes and sandcaster barrels in stores: what is aboard
  /// beyond what the mounts hold.
  ///
  /// A mount fires from its own load ([`Ship::loaded`]), and a Reload refills
  /// it from here. Restored when the scenario is reset. A ship whose stores
  /// run out fires what is in its mounts and then nothing, which is what makes
  /// a long missile duel a question of stores as well as nerve.
  ///
  /// A ship read without `loaded` -- every scenario written before mounts held
  /// loads -- takes this as its whole stock and fills the mounts from it.
  #[serde(default)]
  pub magazine: Magazine,
  /// What each mount holds ready to fire, index-aligned with
  /// [`Ship::weapons`]. A battery's entry holds all its mounts' loads.
  #[serde(default)]
  pub loaded: Vec<Magazine>,
  /// Mounts of each weapon entry knocked out by a large-ship Weapons
  /// critical (High Guard p. 27), index-aligned with [`Ship::weapons`]: a
  /// battery of twelve with three down fires, defends and draws Power for
  /// nine. Disabled mounts come back with a repair of the Weapon system;
  /// destroyed ones do not. Omitted from the wire while every mount is up.
  #[serde(default, skip_serializing_if = "no_mounts_down")]
  pub mounts_down: Vec<u16>,
  /// Spare crew still in low berths, from the design's frozen watch, less
  /// those revived or lost to a Cargo critical. Omitted when none.
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub frozen_watch: u32,
  /// Hull lost to Radiation weapons that shielding protects against, and
  /// to meson weapons, which it does not (High Guard p. 31). Each 10% of
  /// the hull (40% with shielding) is a DM-1 on everything the crew does.
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub radiation_hull_lost: u32,
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub meson_hull_lost: u32,
  /// What each ship did to this one this round, by the attacker's name: the
  /// round summary's raw material. Cleared as each round starts; never on
  /// the wire or in a scenario.
  #[derivative(PartialEq = "ignore")]
  #[serde(skip)]
  pub taken: BTreeMap<String, Taken>,
  /// Who is giving this ship its orders: the people at its consoles, or the
  /// AI service.
  ///
  /// Omitted when `Human`, so every ship and scenario written before AI
  /// control existed serializes exactly as it did.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Controller::is_human")]
  pub controller: Controller,
  /// The ship's standing orders, in plain English.
  ///
  /// World state, not a private channel: the referee sees what every ship was
  /// told, and a human crew can read their own. An AI-controlled ship plans
  /// against them; a scenario author gives pirates doctrine with them.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub orders: Option<String>,
  /// The orders her team's fleet commander gave every ship of the team.
  /// Each ship carries a copy, so they save and travel with the ships; a
  /// ship joining the team takes them up.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub fleet_orders: Option<String>,
  /// The orders her squadron was given, carried by each of its ships in the
  /// same way.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub squadron_orders: Option<String>,
  /// What the ship's side is trying to do, from a small menu: what a trained
  /// commander is scored on, where a model reads `orders`. A side's goal is
  /// the one its ships share. `None` is [`Goal::Destroy`].
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub goal: Option<Goal>,
  /// Where a ship whose goal is Hold holds: a body by name (`"Europa"`) or a
  /// point in space (`[x, y, z]`, metres). `None` holds where the ship's side
  /// started. Read by the AI and by the score; the rules do not enforce it.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub post: Option<Post>,
  /// How close to its post, in km, a ship counts as holding it. `None` is
  /// [`DEFAULT_POST_RADIUS_KM`].
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub post_radius: Option<f64>,
  /// What the AI crewing this ship last reported: whether it is still
  /// deciding the round, its side's plan, and why it gave this ship the orders
  /// it did. Set by the AI service, for the people this ship reports to and
  /// the referee; cleared when the ship goes back to human hands.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub ai_report: Option<AiReport>,
  /// The craft aboard this ship, whole: hull, criticals, crew, loads, orders
  /// and squadron, exactly as they will be when launched. Not entities on
  /// the plot: nothing detects, targets or orders a craft in a berth. On the
  /// wire inside the carrier, which is what a flight-deck console shows.
  /// Omitted when none.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub embarked: Vec<Ship>,
  /// Launches and recoveries this carrier has under way through her
  /// berths, or through a tube this round. Omitted when none.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub flight_ops: Vec<FlightOp>,
  /// The carrier a craft belongs to: set when she is embarked and kept when
  /// she launches, so a pilot or an AI knows where home is. Omitted when
  /// the ship is nobody's craft.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub carrier: Option<String>,
  /// Whole rounds a craft has spent aboard since she last came in. One is
  /// enough to rearm from the carrier's stores. Omitted at zero.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub rounds_aboard: u32,
  /// Scenario files only: the carrier this ship starts aboard. A ship read
  /// with this set is moved into that carrier's `embarked` as the file is
  /// read, and written back out this way, so a file lists every ship at the
  /// top level. Never set on a ship in play.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub aboard: Option<String>,
  /// Held back by the referee: not in play until released. A reserve sits in
  /// [`crate::entity::Entities::reserves`], not among the ships, so nothing
  /// moves, sees or shoots her, and only a referee is sent her. Set on a ship
  /// so a scenario file and the referee's screen can say so.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "is_false")]
  pub reserve: bool,
  /// Held still by a flight operation this round: a carrier with a craft
  /// going out or coming in through a berth, or the craft coming in. No
  /// Thrust, no dodge, no attacks (HG p. 61). Set as the round's orders are
  /// read and cleared as it ends; on the wire while set.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_serializing_if = "is_false")]
  pub pinned: bool,
  /// What the flight deck can do, filled in as the world is sent (see
  /// [`Ship::flight_deck`]) and never read back.
  #[derivative(PartialEq = "ignore")]
  #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub flight_deck: Option<FlightDeck>,
}

fn default_power_multiplier() -> f32 {
  1.0
}

/// A helper function to avoid serializing when zero.  It makes
/// the use of a reference a bit funny, but necessary.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_power_multiplier(value: &f32) -> bool {
  (*value - 1.0).abs() < f32::EPSILON
}

/// What an ion hit takes from a ship, or several that lapse at the same time.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, TS)]
struct IonLoss {
  power: u32,
  bandwidth: u32,
  /// Full rounds it still has to run.
  rounds: u8,
}

/// A helper function to avoid serializing when zero.  It makes
/// the use of a reference a bit funny, but necessary.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_u8(value: &u8) -> bool {
  *value == 0
}

/// Active sensors default to on: a ship runs them unless the crew decides to
/// go quiet.
fn default_true() -> bool {
  true
}

/// Paired with `default_true` so a ship running normally adds nothing to the
/// wire or to a saved scenario.
///
/// Takes a reference because that is what `skip_serializing_if` hands it, the
/// same wrinkle as the other helpers here.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_true(value: &bool) -> bool {
  *value
}

/// A helper function to avoid serializing when zero.  It makes
/// the use of a reference a bit funny, but necessary.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn no_mounts_down(mounts_down: &[u16]) -> bool {
  mounts_down.iter().all(|down| *down == 0)
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_u32(value: &u32) -> bool {
  *value == 0
}

/// A helper function to avoid serializing when zero.  It makes
/// the use of a reference a bit funny, but necessary.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(value: &bool) -> bool {
  !value
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_i16(value: &i16) -> bool {
  *value == 0
}

fn format_ship_template_name_only(value: &Arc<ShipDesignTemplate>, f: &mut Formatter<'_>) -> FmtResult {
  write!(f, "\"{}\"", value.name)
}

// Each flag is a separate fact about the hull, set from its design sheet.
#[allow(clippy::struct_excessive_bools)]
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, Clone, TS)]
pub struct ShipDesignTemplate {
  pub name: String,
  pub displacement: u32,
  pub hull: u32,
  pub armor: u32,
  pub maneuver: u8,
  pub jump: u8,
  pub power: u32,
  pub fuel: u32,
  pub crew: u32,
  pub sensors: Sensors,
  #[ts(optional)]
  pub stealth: Option<Stealth>,
  #[ts(optional)]
  pub countermeasures: Option<CounterMeasures>,
  pub computer: u32,
  /// A streamlined hull (High Guard p. 6), able to fly in an atmosphere and
  /// land. Written only when true.
  #[serde(default, skip_serializing_if = "is_false")]
  pub streamlined: bool,
  /// The crew this ship flies with, for a design that is one particular ship
  /// rather than a class.
  ///
  /// HMS Executor is a single hull with a single crew; restating their skills
  /// in every scenario is how they drift, and they had -- three scenarios gave
  /// her three different crews. Gunnery makes the case on its own: it is
  /// index-aligned with `weapons` below, so a design whose armament changes
  /// silently misaligns every scenario's array onto the wrong mounts.
  ///
  /// A scenario that states its own `crew` still wins, so a wounded or
  /// replacement crew stays expressible. Left unset on class designs, where
  /// there is no such thing as "the" crew.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub crew_skills: Option<Crew>,
  pub weapons: Vec<Weapon>,
  /// Directed defensive systems (High Guard pp. 40-41).  Omitted from the wire
  /// when empty, so every design written before screens existed is unchanged.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub screens: Vec<ScreenType>,
  /// Everything else the hull is fitted with: a holographic hull, repair
  /// drones. Omitted from the wire when empty.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub features: Vec<ShipFeature>,
  /// Missiles, torpedoes and sandcaster barrels aboard. Absent means the
  /// usual load for what the ship is armed with.
  #[serde(default, skip_serializing_if = "Magazine::is_empty")]
  pub magazine: Magazine,
  /// What the design costs to buy, in millions of credits, as its data sheet
  /// gives it. Nothing reads it yet: it is for building and balancing
  /// scenarios by price, Trillion Credit Squadron style.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub cost_mcr: Option<f64>,
  /// The software the design is sold with. A scenario can add to it.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub software: Vec<Software>,
  /// Jump Control Specialisation: Processing is +5 for Jump Control software
  /// only (Core Rulebook p. 180). The Type-S scout's Computer/5bis is how it
  /// runs Jump Control/2 on a Processing 5 machine.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub computer_bis: bool,
  /// Hardened against electromagnetic attack: immune to ion weapons.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub computer_fib: bool,
  /// Radiation shielding (High Guard p. 31): the crew's radiation DM grows
  /// a step for every 40% of hull lost to Radiation weapons rather than
  /// every 10%. Meson weapons ignore it.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub radiation_shielding: bool,
  /// How many times the manoeuvre drive takes the Energy Efficient
  /// advantage: each makes it draw "25% less Power than normal" (High Guard
  /// p. 71), and the book stacks it (a "Thrust 5 (energy efficient x3)"
  /// drive, p. 183). Three is a quarter of the usual draw, and the most it
  /// can come to.
  #[serde(default, skip_serializing_if = "is_zero_u8")]
  pub drive_energy_efficient: u8,
  /// The critical-hit locations walled in by armoured bulkheads (High Guard
  /// p. 43): a critical there is one Severity less, never below 1. Weapons
  /// are bulkheaded mount by mount, with [`Weapon::armoured`], since a
  /// Weapons critical on a big ship lands on one mount; `Weapon` here does
  /// nothing.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub armoured_bulkheads: Vec<ShipSystem>,
  /// How many times each kind of screen takes the Energy Efficient
  /// advantage: each is 25% less Power, as for the drive, to a quarter.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub screen_energy_efficient: BTreeMap<ScreenType, u8>,
  /// A planetoid hull, whose usable space is less than its tonnage (High
  /// Guard p. 11). Absent for every other hull.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub hull_configuration: Option<HullConfiguration>,
  /// The frozen watch: spare crew held in low berths, who can be revived to
  /// replace crew lost to criticals (High Guard p. 27).
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub frozen_watch: u32,
  pub tl: u8,
  /// Broad role used to group designs in the ship-design picker, e.g. "Trader",
  /// "Escort", "Small Craft".  Purely presentational; absent on older designs.
  #[ts(optional)]
  pub role: Option<String>,
  /// Where the design came from, e.g. "High Guard", "Ships of the Reach".
  /// Used as a secondary grouping and shown in the design tooltip.
  #[ts(optional)]
  pub source: Option<String>,
}

/// A High Guard weapon Advantage or Disadvantage (pp. 70-71).
///
/// These attach to the **weapon**, not the mount: the book fits a triple turret
/// with "long range, high yield pulse lasers x2, sandcaster", where only the
/// lasers are modified.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, EnumIter, TS)]
pub enum WeaponModifier {
  /// DM+1 to all attack rolls.
  Accurate,
  /// DM-1 to all attack rolls.
  Inaccurate,
  /// Rolling damage, every `1` counts as `2`.  Not applicable to missiles or
  /// torpedoes.
  HighYield,
  /// Rolling damage, every `1` and `2` counts as `3`.  Not applicable to
  /// missiles or torpedoes.
  VeryHighYield,
  /// AP+2.  Lasers and particle weapons only.
  IntenseFocus,
  /// Range increased by one band, to a maximum of Very Long.
  LongRange,
  /// Critical hits on this weapon are one Severity lower.
  Resilient,
  /// Consumes 25% less Power, per advantage, to a quarter of the usual draw.
  EnergyEfficient,
  /// Consumes 30% more Power, per disadvantage.
  EnergyInefficient,
  /// 10% less tonnage.  Recorded but inert: tonnage is not validated.
  SizeReduction,
  /// 25% more tonnage.  Recorded but inert, as above.
  IncreasedSize,
  /// DM+1 to repair attempts.  Recorded but inert.
  EasyToRepair,
}

impl From<WeaponModifier> for String {
  fn from(m: WeaponModifier) -> Self {
    match m {
      WeaponModifier::Accurate => "accurate".to_string(),
      WeaponModifier::Inaccurate => "inaccurate".to_string(),
      WeaponModifier::HighYield => "high yield".to_string(),
      WeaponModifier::VeryHighYield => "very high yield".to_string(),
      WeaponModifier::IntenseFocus => "intense focus".to_string(),
      WeaponModifier::LongRange => "long range".to_string(),
      WeaponModifier::Resilient => "resilient".to_string(),
      WeaponModifier::EnergyEfficient => "energy efficient".to_string(),
      WeaponModifier::EnergyInefficient => "energy inefficient".to_string(),
      WeaponModifier::SizeReduction => "size reduction".to_string(),
      WeaponModifier::IncreasedSize => "increased size".to_string(),
      WeaponModifier::EasyToRepair => "easy to repair".to_string(),
    }
  }
}

/// One gun inside a mount.
///
/// Modifiers live here rather than on the mount because the book fits a triple
/// turret with "long range, high yield pulse lasers x2, sandcaster" -- only the
/// lasers are modified.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, TS)]
pub struct Gun {
  pub kind: WeaponType,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub modifiers: Vec<WeaponModifier>,
}

impl Gun {
  /// The share of its kind's Power this gun draws, in percent (High Guard
  /// p. 70): less 25% for each Energy Efficient advantage, to a quarter, and
  /// 30% more for each Energy Inefficient disadvantage.
  #[must_use]
  pub fn power_percent(&self) -> u32 {
    let count = |wanted: WeaponModifier| {
      u32::try_from(self.modifiers.iter().filter(|m| **m == wanted).count()).unwrap_or(u32::MAX)
    };
    100 - 25 * count(WeaponModifier::EnergyEfficient).min(3) + 30 * count(WeaponModifier::EnergyInefficient)
  }

  #[must_use]
  pub fn new(kind: WeaponType) -> Self {
    Gun {
      kind,
      modifiers: vec![],
    }
  }

  #[must_use]
  pub fn with_modifiers(kind: WeaponType, modifiers: Vec<WeaponModifier>) -> Self {
    Gun { kind, modifiers }
  }
}

/// A mount resolved down to the one weapon type it is firing.
///
/// A mixed turret may only use one type per round (Core Rulebook p. 166), so
/// everything downstream of that choice works on this rather than on the mount.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Firing<'a> {
  pub kind: WeaponType,
  pub mount: &'a WeaponMount,
  pub modifiers: &'a [WeaponModifier],
  /// Guns of this type in the mount, for the same-type damage bonus.
  pub count: u8,
  /// A gunner's cap on the salvo, when they chose to throw fewer than the
  /// mount holds. `None` is the whole salvo. Means nothing to direct fire.
  pub salvo_limit: Option<u16>,
  /// The type of missile or torpedo. When launching, `None` leaves the choice
  /// to the launcher; when attacking, it is a standard one.
  pub warhead: Option<Warhead>,
}

/// One weapon mount and everything bolted into it.
///
/// This is the unit `weapon_id` addresses and the unit a gunner is assigned to,
/// which is why a mixed turret is one `Weapon` with several `Gun`s rather than
/// several `Weapon`s.  A turret holds one to three guns; every other mount holds
/// exactly one.
///
/// See `docs/mixed_turrets_design.md`.  The wire format still writes the older
/// `{kind, mount, modifiers}` shape whenever every gun matches, so existing
/// designs are unchanged -- see the `Serialize`/`Deserialize` impls below.
#[derive(Debug, Clone, PartialEq, Eq, TS)]
#[ts(as = "WeaponOut<'static>")]
pub struct Weapon {
  pub mount: WeaponMount,
  pub guns: Vec<Gun>,
  /// How many identical mounts this entry is: 1 for a single mount, more for
  /// a battery (Imperial Navy p. 113). A battery is one weapon to the rest of
  /// Callisto -- one index, one gunner, one target a round -- and each of its
  /// mounts rolls its own attack. Written to the wire only when above 1, so
  /// every design without batteries is unchanged. See [`form_batteries`].
  pub count: u16,
  /// Walled in by an armoured bulkhead (High Guard p. 43): a Weapons
  /// critical that lands on this mount does so at one Severity less, never
  /// below 1. Written to the wire only when set.
  pub armoured: bool,
}

impl Weapon {
  /// A mount holding `count` identical guns.
  #[must_use]
  pub fn uniform(kind: WeaponType, mount: WeaponMount, count: u8) -> Self {
    Weapon {
      mount,
      guns: (0..count.max(1)).map(|_| Gun::new(kind)).collect(),
      count: 1,
      armoured: false,
    }
  }

  /// A mount holding a single gun, for barbettes, bays and fixed mounts.
  #[must_use]
  pub fn single(kind: WeaponType, mount: WeaponMount) -> Self {
    Weapon {
      mount,
      guns: vec![Gun::new(kind)],
      count: 1,
      armoured: false,
    }
  }

  /// This mount `count` times over, as a battery.
  #[cfg(test)]
  #[must_use]
  pub fn times(self, count: u16) -> Self {
    Weapon {
      count: count.max(1),
      ..self
    }
  }

  /// The mounts in this entry: one for a single mount, more for a battery.
  #[must_use]
  pub fn mounts(&self) -> u16 {
    self.count.max(1)
  }

  /// Whether this kind of mount can be grouped into a battery: turrets and
  /// barbettes (Imperial Navy p. 113) and bays (p. 99). A fixed mount and a
  /// spinal mount are single weapons, and a point-defence battery is already
  /// a battery of its own; an entry of several of those is that many separate
  /// weapons.
  #[must_use]
  pub fn can_be_battery(&self) -> bool {
    matches!(self.mount, WeaponMount::Turret | WeaponMount::Barbette | WeaponMount::Bay(_))
  }

  /// True when every gun in this mount is the same type.
  ///
  /// A uniform mount fires all its guns together; a mixed one must choose a
  /// type each round (Core Rulebook p. 166).
  #[must_use]
  pub fn is_uniform(&self) -> bool {
    self.guns.windows(2).all(|pair| pair[0].kind == pair[1].kind)
  }

  /// The distinct weapon types in this mount, in first-appearance order.
  #[must_use]
  pub fn kinds(&self) -> Vec<WeaponType> {
    let mut seen: Vec<WeaponType> = Vec::new();
    for gun in &self.guns {
      if !seen.contains(&gun.kind) {
        seen.push(gun.kind);
      }
    }
    seen
  }

  /// How many guns of `kind` this mount holds.
  ///
  /// This is the count the same-type damage bonus and the sandcaster and
  /// point-defence tallies all want -- not the size of the turret, which in a
  /// mixed mount overstates every one of them.
  #[must_use]
  pub fn count_of(&self, kind: WeaponType) -> u8 {
    u8::try_from(self.guns.iter().filter(|gun| gun.kind == kind).count()).unwrap_or(u8::MAX)
  }

  /// Whether this mount carries any gun of `kind`.
  #[must_use]
  pub fn has_kind(&self, kind: WeaponType) -> bool {
    self.guns.iter().any(|gun| gun.kind == kind)
  }

  /// Resolve this mount for firing a particular weapon type.
  ///
  /// `None` when the mount carries no gun of that type.  The `count` is the
  /// number of guns of that type -- not the size of the turret -- which is what
  /// the same-type damage bonus wants, and the distinction only matters once a
  /// turret can hold different weapons.
  #[must_use]
  pub fn firing(&self, kind: WeaponType) -> Option<Firing<'_>> {
    let count = self.count_of(kind);
    if count == 0 {
      return None;
    }
    let modifiers = self
      .guns
      .iter()
      .find(|gun| gun.kind == kind)
      .map_or(&[] as &[WeaponModifier], |gun| gun.modifiers.as_slice());
    Some(Firing {
      kind,
      mount: &self.mount,
      modifiers,
      count,
      salvo_limit: None,
      warhead: None,
    })
  }

  /// Counts what this mount launches at once, a battery's mounts together.
  ///
  /// # Arguments
  /// * `kind` - Missile or torpedo.
  ///
  /// # Returns
  /// The missiles or torpedoes in a full salvo, or 0 if it launches none.
  #[must_use]
  pub fn full_salvo(&self, kind: WeaponType) -> u32 {
    self.firing(kind).map_or(0, |firing| {
      let each = match crate::rules_tables::profile_for(kind, firing.mount).and_then(|profile| profile.salvo) {
        Some(Salvo::PerGun) => u32::from(firing.count),
        Some(Salvo::Fixed(count)) => u32::from(count),
        None => 0,
      };
      each * u32::from(self.mounts())
    })
  }

  /// This mount holding only its guns of one type, as a salvo in flight
  /// carries it: what a launcher threw is no longer part of a mixed turret.
  ///
  /// # Arguments
  /// * `kind` - The weapon type to keep.
  ///
  /// # Returns
  /// The mount with no other guns in it: none at all if it has none of `kind`.
  #[must_use]
  pub fn only(&self, kind: WeaponType) -> Weapon {
    Weapon {
      mount: self.mount.clone(),
      guns: self.guns.iter().filter(|gun| gun.kind == kind).cloned().collect(),
      ..*self
    }
  }

  /// Resolve a uniform mount, or the first gun of a mixed one.
  #[must_use]
  pub fn firing_default(&self) -> Option<Firing<'_>> {
    self.guns.first().and_then(|gun| self.firing(gun.kind))
  }

  /// The type a uniform mount fires, or the first gun's type otherwise.
  ///
  /// Callers that must handle a mixed mount correctly should use [`kinds`] or
  /// [`count_of`]; this exists for logging and display.
  #[must_use]
  pub fn primary_kind(&self) -> WeaponType {
    self.guns.first().map_or(WeaponType::Beam, |gun| gun.kind)
  }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum WeaponMount {
  /// A turret holds one to three guns; the count lives in `Weapon::guns`
  /// rather than here, so the two cannot disagree.
  Turret,
  Barbette,
  Bay(BaySize),
  /// A single weapon bolted to the hull.  Unlike a turret it cannot traverse,
  /// so it fires along the thrust vector only and cannot serve as point defense.
  FixedMount,
  /// A 20-ton point-defence battery consuming one Hardpoint.  The `u8` is the
  /// book's Type -- 1, 2 or 3 (High Guard p. 40) -- which sets its Intercept.
  ///
  /// The grade lives here rather than on [`WeaponType`] so that a second family
  /// of batteries (the book also sells gauss ones) is a single new `WeaponType`
  /// reusing these same mounts.
  Battery(u8),
  /// A spinal mount (High Guard pp. 34-36): one weapon the length of the
  /// ship, built as a whole `multiple` of its type's Base Size. Damage, Power
  /// and cost scale with the multiple; range and traits are the type's.
  ///
  /// `tl` is the weapon's own Tech Level when it is not the design's: the
  /// Azhanti High Lightning is a TL14 hull with a TL12 particle spinal
  /// (High Guard p. 257). It only decides the tonnage (see
  /// [`crate::rules_tables::spinal_tons`]), never how the weapon fires.
  Spinal {
    multiple: u8,
    tl: Option<u8>,
  },
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, TS)]
pub enum BaySize {
  Small,
  Medium,
  Large,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, EnumIter, TS)]
pub enum WeaponType {
  Beam = 0,
  Pulse,
  Missile,
  Sand,
  Particle,
  // Everything below was added after the fact.  Variants are appended rather
  // than sorted into place because scenario and design JSON round-trips these
  // by name, and because the older entries above are load-bearing in saved
  // games.  Order carries no meaning.
  Torpedo,
  Fusion,
  Plasma,
  Railgun,
  Meson,
  MassDriver,
  Repulsor,
  /// An ion cannon.  Instead of damaging the hull it temporarily drains the
  /// target's Power, disabling rather than destroying (High Guard p. 30).
  Ion,
  /// A point-defence laser battery.  Never fires offensively and never takes an
  /// attack roll: it is a passive sink that deletes incoming missiles.  Its
  /// Intercept grade lives on [`WeaponMount::Battery`].
  PointDefense,
}

/// A weapon mount with the turret count erased.
///
/// Turret size scales the *number of guns*, never the damage multiple, so every
/// `Turret(n)` shares one profile.  `FixedMount` is our own concept rather than
/// the book's — High Guard treats a fixed mount as a turret that cannot
/// traverse — so it resolves to the same profiles a turret gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, EnumIter)]
pub enum MountClass {
  Turret,
  Fixed,
  Barbette,
  SmallBay,
  MediumBay,
  LargeBay,
  /// Point-defence batteries.  Unlike every other class this is not a size --
  /// all batteries are 20 tons -- but it has to be distinct so the profile
  /// table can refuse to put a gun in one.
  Battery,
  /// A spinal mount at a multiple of one. [`crate::rules_tables::profile_for`]
  /// scales the dice for the real multiple.
  Spinal,
}

impl From<&WeaponMount> for MountClass {
  fn from(mount: &WeaponMount) -> Self {
    match mount {
      WeaponMount::Turret => MountClass::Turret,
      WeaponMount::FixedMount => MountClass::Fixed,
      WeaponMount::Barbette => MountClass::Barbette,
      WeaponMount::Bay(BaySize::Small) => MountClass::SmallBay,
      WeaponMount::Bay(BaySize::Medium) => MountClass::MediumBay,
      WeaponMount::Bay(BaySize::Large) => MountClass::LargeBay,
      WeaponMount::Battery(_) => MountClass::Battery,
      WeaponMount::Spinal { .. } => MountClass::Spinal,
    }
  }
}

impl WeaponMount {
  /// The multiple of a spinal mount, or `None` for any other mount.
  #[must_use]
  pub fn spinal_multiple(&self) -> Option<u8> {
    match self {
      WeaponMount::Spinal { multiple, .. } => Some((*multiple).max(1)),
      _ => None,
    }
  }

  /// What this mount multiplies a direct-fire hit by, once armour is taken
  /// off (High Guard p. 29).
  ///
  /// # Returns
  /// The Damage Multiple: 1 for a mount that has none.
  #[must_use]
  pub fn damage_multiple(&self) -> u32 {
    crate::rules_tables::damage_multiple(MountClass::from(self))
  }
}

/// How many objects a launcher throws per attack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Salvo {
  /// One per gun in the mount, i.e. `Turret(n)` launches `n`.
  PerGun,
  /// A large missile bay throws 120, so this does not fit in a `u8`.
  Fixed(u16),
}

/// Everything about a weapon that depends on how it is mounted.
///
/// A weapon scales its output in exactly one of two ways, never both: direct-fire
/// weapons multiply damage by the mount's Damage Multiple (High Guard p. 29),
/// while launchers throw a bigger salvo and take no multiple at all. That
/// invariant is why `use_multiple` and `salvo` are always opposites in the
/// table below.
// The bools are the book's weapon traits, which are genuinely independent of
// one another -- a weapon can be any combination of them.  Bundling them into
// a flags type would obscure the mapping to the printed tables without making
// any illegal state unrepresentable.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeaponProfile {
  /// Tech level of the weapon itself, which drives the Smart DM.
  pub tl: u8,
  pub damage_dice: u8,
  /// What the damage roll is multiplied by before armour. An ion warhead's is
  /// multiplied by the attack's Effect as well (High Guard pp. 38 and 41).
  pub damage_factor: u32,
  pub hit_mod: i32,
  /// The longest band this reaches; `None` is the book's "Special", meaning
  /// range never rules the shot out.
  pub max_range: Option<Range>,
  /// Armour ignored before damage is reduced. [`AP_INFINITE`] ignores all of it.
  pub ap: u8,
  pub radiation: bool,
  /// Smart rounds add their TL minus the target's, clamped to +1..=+6
  /// (Core Rulebook p. 79).
  pub smart: bool,
  pub use_multiple: bool,
  /// `None` for direct-fire weapons.
  pub salvo: Option<Salvo>,
  /// Damage suppresses the target's Power instead of harming its hull
  /// (High Guard p. 30).  Nothing is permanently destroyed.
  pub ion: bool,
  /// Armour takes this percentage off the damage per point, rather than
  /// being subtracted from it: 3 for a particle spinal and 2 for a railgun
  /// spinal (High Guard p. 36). Zero for every other weapon, which subtracts.
  pub armour_percent: u8,
  /// The Orbital Bombardment trait: DM-12 against anything that can
  /// manoeuvre (High Guard p. 30).
  pub bombardment: bool,
}

// --- Weapon wire format ---------------------------------------------------
//
// A `Weapon` used to be one gun that knew its mount: `{kind, mount: {Turret: 3},
// modifiers}` meant a triple turret of three identical guns.  It is now a mount
// holding a list of guns, so that a turret can hold different ones.
//
// Both spellings are read.  The old one is still *written* whenever every gun in
// a mount matches, which is every design in the library, so this change leaves
// those files byte-identical and only a genuinely mixed turret gets new syntax.

/// The mount as it appears on the wire, where a turret still carries its size.
#[derive(Serialize, Deserialize, TS)]
enum MountWire {
  Turret(u8),
  Barbette,
  Bay(BaySize),
  FixedMount,
  Battery(u8),
  Spinal(SpinalWire),
}

/// A spinal mount on the wire: `{"Spinal": 3}` for a 3× mount at the design's
/// Tech Level, `{"Spinal": {"multiple": 2, "tl": 12}}` when the weapon's own
/// TL differs.
#[derive(Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(optional_fields)]
enum SpinalWire {
  Multiple(u8),
  Stated {
    multiple: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tl: Option<u8>,
  },
}

impl MountWire {
  fn to_mount(&self) -> WeaponMount {
    match self {
      MountWire::Turret(_) => WeaponMount::Turret,
      MountWire::Barbette => WeaponMount::Barbette,
      MountWire::Bay(size) => WeaponMount::Bay(*size),
      MountWire::FixedMount => WeaponMount::FixedMount,
      MountWire::Battery(grade) => WeaponMount::Battery(*grade),
      MountWire::Spinal(SpinalWire::Multiple(multiple)) => WeaponMount::Spinal {
        multiple: *multiple,
        tl: None,
      },
      MountWire::Spinal(SpinalWire::Stated { multiple, tl }) => WeaponMount::Spinal {
        multiple: *multiple,
        tl: *tl,
      },
    }
  }

  fn from_mount(mount: &WeaponMount, guns: usize) -> Self {
    match mount {
      WeaponMount::Turret => MountWire::Turret(u8::try_from(guns).unwrap_or(1)),
      WeaponMount::Barbette => MountWire::Barbette,
      WeaponMount::Bay(size) => MountWire::Bay(*size),
      WeaponMount::FixedMount => MountWire::FixedMount,
      WeaponMount::Battery(grade) => MountWire::Battery(*grade),
      WeaponMount::Spinal { multiple, tl: None } => MountWire::Spinal(SpinalWire::Multiple(*multiple)),
      WeaponMount::Spinal { multiple, tl } => MountWire::Spinal(SpinalWire::Stated {
        multiple: *multiple,
        tl: *tl,
      }),
    }
  }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WeaponWire {
  /// The shape every existing design file uses: one kind, and a turret size.
  Uniform {
    kind: WeaponType,
    mount: MountWire,
    #[serde(default)]
    modifiers: Vec<WeaponModifier>,
    /// Mounts in a battery; absent for a single mount.
    #[serde(default = "one_mount")]
    count: u16,
    #[serde(default)]
    armoured: bool,
  },
  /// A mount listing its guns, needed only when they differ.
  Guns {
    mount: MountWire,
    guns: Vec<Gun>,
    #[serde(default = "one_mount")]
    count: u16,
    #[serde(default)]
    armoured: bool,
  },
}

fn one_mount() -> u16 {
  1
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_one_mount(count: &u16) -> bool {
  *count <= 1
}

impl<'de> Deserialize<'de> for Weapon {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    Ok(match WeaponWire::deserialize(deserializer)? {
      WeaponWire::Uniform {
        kind,
        mount,
        modifiers,
        count: mounts,
        armoured,
      } => {
        // A turret's size becomes that many identical guns; everything else
        // holds exactly one.
        let count = match mount {
          MountWire::Turret(size) => size.max(1),
          _ => 1,
        };
        Weapon {
          mount: mount.to_mount(),
          guns: (0..count)
            .map(|_| Gun {
              kind,
              modifiers: modifiers.clone(),
            })
            .collect(),
          count: mounts.max(1),
          armoured,
        }
      }
      WeaponWire::Guns {
        mount,
        guns,
        count,
        armoured,
      } => Weapon {
        mount: mount.to_mount(),
        guns,
        count: count.max(1),
        armoured,
      },
    })
  }
}

impl Serialize for Weapon {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    let mount = MountWire::from_mount(&self.mount, self.guns.len());
    if self.is_uniform() {
      // Write the older shape so existing designs round-trip unchanged.
      let first = self.guns.first();
      WeaponOut::Uniform {
        kind: first.map_or(WeaponType::Beam, |gun| gun.kind),
        mount,
        modifiers: first.map_or_default(|gun| gun.modifiers.clone()),
        count: self.count,
        armoured: self.armoured,
      }
      .serialize(serializer)
    } else {
      WeaponOut::Guns {
        mount,
        guns: &self.guns,
        count: self.count,
        armoured: self.armoured,
      }
      .serialize(serializer)
    }
  }
}

/// A weapon as it is written, in the same two shapes [`WeaponWire`] reads.
#[derive(Serialize, TS)]
#[serde(untagged)]
enum WeaponOut<'a> {
  /// Every gun is the same type.
  Uniform {
    kind: WeaponType,
    mount: MountWire,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<_>")]
    modifiers: Vec<WeaponModifier>,
    /// Mounts in a battery; absent for a single mount.
    #[serde(skip_serializing_if = "is_one_mount")]
    #[ts(optional, as = "Option<_>")]
    count: u16,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<_>")]
    armoured: bool,
  },
  /// The guns differ, so each is listed.
  Guns {
    mount: MountWire,
    guns: &'a [Gun],
    /// Mounts in a battery; absent for a single mount.
    #[serde(skip_serializing_if = "is_one_mount")]
    #[ts(optional, as = "Option<_>")]
    count: u16,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<_>")]
    armoured: bool,
  },
}

/// The most mounts a battery may hold on a hull of this size (Imperial Navy
/// p. 113): 4 up to 999 tons, 8 to 9,999, 16 to 99,999, and 32 above. The
/// table starts at 100 tons; anything smaller takes the first row.
#[must_use]
pub fn battery_limit(displacement: u32) -> u16 {
  match displacement {
    0..1_000 => 4,
    1_000..10_000 => 8,
    10_000..100_000 => 16,
    _ => 32,
  }
}

/// Split each entry of more than one mount into batteries no bigger than the
/// hull allows: full batteries first, then what is left. An entry that cannot
/// be a battery (see [`Weapon::can_be_battery`]) becomes that many single
/// weapons. Entries of one mount are left exactly as they are, so a design
/// without batteries comes out identical.
///
/// This is what the rest of Callisto addresses by index: gunners, targets,
/// power and criticals are all by battery.
#[must_use]
pub fn form_batteries(weapons: &[Weapon], displacement: u32) -> Vec<Weapon> {
  let limit = battery_limit(displacement);
  weapons
    .iter()
    .flat_map(|weapon| {
      let mounts = weapon.mounts();
      let size = if weapon.can_be_battery() { limit } else { 1 };
      let batteries = mounts.div_ceil(size);
      (0..batteries).map(move |i| {
        let in_this = size.min(mounts - i * size);
        Weapon {
          count: in_this,
          ..weapon.clone()
        }
      })
    })
    .collect()
}

/// The hull configurations that change what a design can use (High Guard
/// p. 11). Every other configuration is the default, and absent.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, TS)]
pub enum HullConfiguration {
  /// "80% of the volume of a planetoid is useable as a spacecraft."
  Planetoid,
  /// "For a buffered planetoid, 65% of the volume is useable."
  BufferedPlanetoid,
}

impl HullConfiguration {
  /// The share of the hull's tonnage that is usable, in percent.
  #[must_use]
  pub const fn usable_percent(self) -> u32 {
    match self {
      HullConfiguration::Planetoid => 80,
      HullConfiguration::BufferedPlanetoid => 65,
    }
  }
}

/// A directed defensive system that reduces the damage of a specific kind of
/// attack (High Guard pp. 40-41).
///
/// Screens are not weapons: they have no mount, consume no Hardpoint, never
/// fire, and cannot be aimed.  They live in their own list rather than in
/// `Ship::weapons()` for exactly that reason.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, EnumIter, TS)]
pub enum ScreenType {
  /// Reduces meson weapon damage by 2D x 10.
  Meson,
  /// Reduces fusion and nuclear-warhead damage by 2D.
  NuclearDamper,
}

impl ScreenType {
  /// What one screen draws (High Guard p. 41): 30 for a meson screen, 20
  /// for a nuclear damper.
  #[must_use]
  pub const fn power(self) -> u32 {
    match self {
      ScreenType::Meson => 30,
      ScreenType::NuclearDamper => 20,
    }
  }

  /// The screens of this kind, for a power board.
  #[must_use]
  pub const fn plural(self) -> &'static str {
    match self {
      ScreenType::Meson => "Meson screens",
      ScreenType::NuclearDamper => "Nuclear dampers",
    }
  }

  /// Damage dice this screen rolls, and the factor its roll is multiplied by.
  ///
  /// The meson screen's x10 is part of its stated reduction, not a separate
  /// step: "a successful use of a meson screen reduces the damage of a meson
  /// weapon by 2D x 10" (High Guard p. 41).
  #[must_use]
  pub const fn reduction_dice(self) -> (u8, u32) {
    match self {
      ScreenType::Meson => (2, 10),
      ScreenType::NuclearDamper => (2, 1),
    }
  }

  /// Whether this screen defends against a given weapon.
  ///
  /// Screens are strictly type-specific: a meson screen does nothing against a
  /// fusion gun and a nuclear damper does nothing against a meson gun.
  #[must_use]
  pub fn defends_against(self, kind: WeaponType) -> bool {
    match self {
      ScreenType::Meson => kind == WeaponType::Meson,
      // Dampers meet nuclear warheads too, in `Ship::damp_nuclear`.
      ScreenType::NuclearDamper => kind == WeaponType::Fusion,
    }
  }
}

/// The screens angled at one hit, and what they take off it between them.
///
/// `reduction` is their whole roll, which may be more than the hit had; the
/// excess is lost, since a screen is angled at one attack only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Screening {
  pub reduction: u32,
  pub screens: u32,
  /// Whether they take the Radiation trait off it too.
  pub stops_radiation: bool,
}

impl From<ScreenType> for String {
  fn from(s: ScreenType) -> Self {
    match s {
      ScreenType::Meson => "meson screen".to_string(),
      ScreenType::NuclearDamper => "nuclear damper".to_string(),
    }
  }
}

/// Meson guns ignore armour entirely (the book writes this as "AP ∞").
pub const AP_INFINITE: u8 = u8::MAX;

impl WeaponProfile {
  /// A direct-fire weapon: takes the mount's Damage Multiple, throws nothing.
  #[must_use]
  pub const fn gun(tl: u8, damage_dice: u8, max_range: Range) -> Self {
    Self {
      tl,
      damage_dice,
      damage_factor: 1,
      hit_mod: 0,
      max_range: Some(max_range),
      ap: 0,
      radiation: false,
      smart: false,
      use_multiple: true,
      salvo: None,
      ion: false,
      armour_percent: 0,
      bombardment: false,
    }
  }

  /// A launcher: throws `salvo` objects that resolve on impact.  Range is
  /// "Special" and the Damage Multiple never applies — salvo size is the
  /// scaling instead.
  #[must_use]
  pub const fn launcher(tl: u8, damage_dice: u8, salvo: Salvo) -> Self {
    Self {
      tl,
      damage_dice,
      damage_factor: 1,
      hit_mod: 0,
      max_range: None,
      ap: 0,
      radiation: false,
      smart: true,
      use_multiple: false,
      salvo: Some(salvo),
      ion: false,
      armour_percent: 0,
      bombardment: false,
    }
  }

  /// A weapon whose damage the rules leave as "Special", so it rolls nothing.
  #[must_use]
  pub const fn special(tl: u8, max_range: Range) -> Self {
    Self {
      damage_dice: 0,
      use_multiple: false,
      ..Self::gun(tl, 0, max_range)
    }
  }

  #[must_use]
  pub const fn hit(mut self, hit_mod: i32) -> Self {
    self.hit_mod = hit_mod;
    self
  }

  #[must_use]
  pub const fn ap(mut self, ap: u8) -> Self {
    self.ap = ap;
    self
  }

  #[must_use]
  pub const fn rad(mut self) -> Self {
    self.radiation = true;
    self
  }

  /// Armour costs this weapon `percent` of its damage per point instead of
  /// being subtracted (High Guard p. 36).
  #[must_use]
  pub const fn armour_percent(mut self, percent: u8) -> Self {
    self.armour_percent = percent;
    self
  }

  /// The Orbital Bombardment trait (High Guard p. 30).
  #[must_use]
  pub const fn bombardment(mut self) -> Self {
    self.bombardment = true;
    self
  }

  /// The share of the damage, in percent, that armour of `armour` lets
  /// through, after AP. 100 for a weapon that subtracts armour instead, which
  /// [`Self::armour_subtracted`] then handles.
  ///
  /// "Reduced by 3% per point of armour possessed by the target before
  /// applying the Damage Multiple" (High Guard p. 36). A railgun spinal also
  /// has AP 20, which Callisto takes off the armour first: against armour 20
  /// or less it loses nothing, as AP means anywhere else, and past that each
  /// point costs 2%. Never below nothing.
  #[must_use]
  pub fn armour_through(&self, armour: u32) -> u32 {
    let armour = armour.saturating_sub(u32::from(self.ap));
    100_u32.saturating_sub(armour.saturating_mul(u32::from(self.armour_percent)))
  }

  /// The armour this weapon subtracts from its damage, after AP: none for a
  /// weapon that loses a percentage instead.
  #[must_use]
  pub fn armour_subtracted(&self, armour: u32) -> u32 {
    if self.armour_percent > 0 {
      0
    } else {
      armour.saturating_sub(u32::from(self.ap))
    }
  }

  /// Mark this as an ion weapon: it drains Power rather than damaging the hull,
  /// and ignores armour entirely while doing so.
  #[must_use]
  pub const fn ion(mut self) -> Self {
    self.ion = true;
    self.ap = AP_INFINITE;
    self
  }

  /// Apply a weapon's Advantages and Disadvantages to its profile.
  ///
  /// Only the ones that change how a weapon *fires* are handled here; the rest
  /// are recorded on the weapon but inert (power draw and tonnage are not
  /// modelled).  Modifiers the rules forbid for this weapon are ignored rather
  /// than rejected, so a hand-edited design still loads.
  #[must_use]
  pub fn with_modifiers(mut self, kind: WeaponType, modifiers: &[WeaponModifier]) -> Self {
    for modifier in modifiers {
      match modifier {
        WeaponModifier::Accurate => self.hit_mod += 1,
        WeaponModifier::Inaccurate => self.hit_mod -= 1,
        // "Intense Focus can only be applied to lasers and particle weapons."
        WeaponModifier::IntenseFocus if kind.is_laser() || kind == WeaponType::Particle => {
          self.ap = self.ap.saturating_add(2);
        }
        // "The range for the weapon is increased by one band, to a maximum of
        // Very Long."  A launcher has no range band to raise.
        WeaponModifier::LongRange => {
          self.max_range = self.max_range.map(Range::one_band_further);
        }
        // Yield changes the dice themselves; see `min_die`.
        _ => {}
      }
    }
    self
  }

  /// The lowest value any damage die may show, after High Yield.
  ///
  /// "When rolling damage for a High Yield weapon ... any '1's rolled are
  /// counted as '2's", and Very High Yield counts '1's and '2's as '3's
  /// (High Guard p. 71).  Neither applies to missiles or torpedoes.
  #[must_use]
  pub fn min_die(kind: WeaponType, modifiers: &[WeaponModifier]) -> u8 {
    if matches!(kind, WeaponType::Missile | WeaponType::Torpedo) {
      return 1;
    }
    modifiers
      .iter()
      .map(|modifier| match modifier {
        WeaponModifier::VeryHighYield => 3,
        WeaponModifier::HighYield => 2,
        _ => 1,
      })
      .max()
      .unwrap_or(1)
  }

  /// The profile as mounted on a hull of `tons`. Under 100 tons every weapon
  /// sits on a Firmpoint (High Guard p. 26), which cuts a gun's reach to
  /// Close or Adjacent, "may not have its range increased beyond Close by any
  /// means" -- so this comes after [`with_modifiers`](Self::with_modifiers)
  /// -- and leaves missiles and torpedoes alone. Callisto's closest band is
  /// Short, which holds Close and Adjacent, so a firmpoint gun reaches Short.
  #[must_use]
  pub fn on_hull(mut self, tons: u32) -> Self {
    if on_firmpoints(tons) && self.salvo.is_none() {
      self.max_range = self.max_range.map(|_| Range::Short);
    }
    self
  }

  /// Whether this weapon may be fired at `range`.
  #[must_use]
  pub fn reaches(&self, range: Range) -> bool {
    self.max_range.is_none_or(|max| range <= max)
  }
}

#[derive(Serialize, Deserialize, Debug, Default, Clone, Copy, PartialEq, PartialOrd, FromRepr, TS)]
pub enum Sensors {
  Basic = 0,
  #[default]
  Civilian,
  Military,
  Improved,
  Advanced,
}

/// Whether a hull of `tons` carries its weapons on Firmpoints rather than
/// Hardpoints: "Ships of less than 100 tons have Firmpoints" (High Guard
/// p. 26).
#[must_use]
pub const fn on_firmpoints(tons: u32) -> bool {
  tons < 100
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, FromRepr)]
pub enum Range {
  Short = 0,
  Medium,
  Long,
  VeryLong,
  Distant,
}

impl Range {
  /// The next range band out, saturating at Very Long.
  ///
  /// Distant is deliberately not reachable: "the range for the weapon is
  /// increased by one band, to a maximum of Very Long" (High Guard p. 71).
  #[must_use]
  pub const fn one_band_further(self) -> Self {
    match self {
      Range::Short => Range::Medium,
      Range::Medium => Range::Long,
      Range::Long | Range::VeryLong | Range::Distant => Range::VeryLong,
    }
  }
}

impl Display for Range {
  /// Written the way the book writes them. Was the derived `Debug`, which
  /// reached players as the identifier `VeryLong` wherever a band is named.
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let name = match self {
      Range::Short => "Short",
      Range::Medium => "Medium",
      Range::Long => "Long",
      Range::VeryLong => "Very Long",
      Range::Distant => "Distant",
    };
    write!(f, "{name}")
  }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, TS)]
pub enum Stealth {
  Basic,
  Improved,
  Enhanced,
  Advanced,
}

/// The most ships a squadron may hold: what one pass of the per-side
/// network commands.
pub const MAX_SQUADRON: usize = 20;

/// Which side a ship is on.
///
/// Capped at four, and named for colours rather than numbers because the whole
/// point is that the display codes them: a referee reading "Red" on a dropdown
/// and seeing a red ship in the view needs no translation step. `None` means
/// unaligned, which is how every ship built before teams existed arrives.
/// What a side is trying to do: the menu a trained commander is scored on.
/// Written in lower case in scenario files and on the wire.
/// Where a Hold ship holds: a body, by name, or a point in space in metres.
/// Written in a scenario as `"post": "Europa"` or `"post": [0, 0, 6.5e8]`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, TS)]
#[serde(untagged)]
pub enum Post {
  Body(String),
  At([f64; 3]),
}

/// How close to its post a Hold ship counts as holding it, unless its
/// scenario says otherwise: the edge of Long range.
pub const DEFAULT_POST_RADIUS_KM: f64 = 25_000.0;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default, Hash, TS)]
#[serde(rename_all = "lowercase")]
pub enum Goal {
  /// Destroy the enemy or drive them off.
  #[default]
  Destroy,
  /// Keep the position: still there at the end, or the enemy beaten or gone.
  Hold,
  /// Destroy at least a quarter of the enemy's hull, then leave or see it out.
  Raid,
  /// Jump out of the system.
  Escape,
}

/// Who is giving a ship its orders.
///
/// Whole-ship for now: a ship is crewed by people or by the AI service, not
/// some stations of each. Written `AI` in scenario files and on the wire; the
/// Rust name is `Ai` because clippy's `upper_case_acronyms` will not have it
/// otherwise.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default, TS)]
pub enum Controller {
  #[default]
  Human,
  #[serde(rename = "AI")]
  Ai,
}

impl Controller {
  #[must_use]
  pub fn is_human(&self) -> bool {
    *self == Controller::Human
  }
}

/// Where the AI crewing a ship is in its round.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, TS)]
pub enum AiStatus {
  /// Asked the model and waiting for its answer.
  Deciding,
  /// Orders given; the ship is ready.
  Ready,
  /// The model did not answer this round: the ship keeps its last plan.
  NoAnswer,
}

/// The AI's account of a ship's round, as its crew would give it.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, TS)]
#[ts(optional_fields)]
pub struct AiReport {
  pub round: u32,
  pub status: AiStatus,
  /// The side's standing plan.
  #[serde(default)]
  pub plan: Option<String>,
  /// Why this ship was given the orders it was, in one sentence.
  #[serde(default)]
  pub rationale: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, TS)]
pub enum Team {
  Red,
  Blue,
  Green,
  Gold,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, TS)]
pub enum CounterMeasures {
  Standard,
  Military,
}

#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, FromRepr, Deserialize, Serialize, TS)]
pub enum ShipSystem {
  Sensors = 0,
  Powerplant,
  Fuel,
  Weapon,
  Armor,
  Hull,
  Maneuver,
  Cargo,
  Jump,
  Crew,
  Bridge,
}

impl ShipSystem {
  /// Whether an engineer, or the repair drones, can fix this system in a
  /// fight. House rule (see FAQ.md): only the equipment a repair gives back --
  /// the drives, the plant, the guns, the sensors and the bridge. Lost hull,
  /// armour plate, fuel and cargo are gone until a yard replaces them, and
  /// hurt crew are a medic's work, not an engineer's.
  #[must_use]
  pub fn repairable(self) -> bool {
    matches!(
      self,
      ShipSystem::Maneuver
        | ShipSystem::Powerplant
        | ShipSystem::Jump
        | ShipSystem::Weapon
        | ShipSystem::Sensors
        | ShipSystem::Bridge
    )
  }
}

/// A station on the bridge that a bridge critical hit can knock out.
///
/// The Core Rulebook (p. 170) says "random bridge station" and never lists them,
/// so this is our list. Numbered from zero here, one to six on the die. Gunners
/// are not on it: High Guard p. 91 has gunnery control dispersed through a ship,
/// and a ship "with its bridge destroyed can still be lethal as long as its
/// guns keep firing" -- but the fire control that directs them is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromRepr, EnumIter, Deserialize, Serialize, TS)]
pub enum BridgeStation {
  /// Transmitting and sensor hand-off.
  Comms = 0,
  /// The sensop's actions: locks, breaking locks and jamming.
  Sensors,
  /// Acceleration, jump and hand-off, which all need the computer.
  Computer,
  /// Jump.
  Astrogation,
  /// Every weapon, point defence included.
  FireControl,
  /// Acceleration, evasion and assisting the gunners.
  Pilot,
}

impl BridgeStation {
  pub const COUNT: usize = 6;

  /// Roll 1D for the station a hit lands on.
  #[must_use]
  pub fn random(rng: &mut dyn RngCore) -> BridgeStation {
    BridgeStation::from_repr(usize::from(crate::combat::roll(rng) - 1)).unwrap_or(BridgeStation::Comms)
  }

  /// What losing this station stops, for the crit message.
  #[must_use]
  pub fn loses(self) -> &'static str {
    match self {
      BridgeStation::Comms => "no transmitting or sensor hand-off",
      BridgeStation::Sensors => "no sensor locks or jamming",
      BridgeStation::Computer => "no acceleration, jump or sensor hand-off",
      BridgeStation::Astrogation => "no jump",
      BridgeStation::FireControl => "no weapons fire or point defence",
      BridgeStation::Pilot => "no acceleration, evasion or assisting gunners",
    }
  }
}

impl Display for BridgeStation {
  fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
    f.write_str(match self {
      BridgeStation::Comms => "comms",
      BridgeStation::Sensors => "sensors",
      BridgeStation::Computer => "computer",
      BridgeStation::Astrogation => "astrogation",
      BridgeStation::FireControl => "fire control",
      BridgeStation::Pilot => "pilot",
    })
  }
}

/// A call on the ship's power plant.
///
/// The engineer can shut most of these down to free Power for something else
/// (Core Rulebook p. 171, Offline System). Basic ship systems cannot be shut
/// off, but High Guard p. 17 allows them to run at half in an emergency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, TS)]
pub enum PowerSystem {
  /// Life support, gravity, heat and light: 20% of the hull's tonnage.
  Basic,
  Sensors,
  /// The manoeuvre drive, at the Thrust the drive is rated for.
  Maneuver,
  /// The jump drive, which only draws when the ship actually jumps.
  Jump,
  /// One weapon mount, by its index in the ship's armament.
  Weapon(usize),
  /// Every screen of one kind: they are switched together.
  Screens(ScreenType),
  /// Anything else the hull carries that draws Power and can be switched: a
  /// Harrier's holographic hull, a cargo lifter, a research suite. Indexed
  /// into the design's `features` list.
  ///
  /// The ship's computer will join this table once computers do anything;
  /// it is a draw like any other and belongs in the budget beside these.
  Feature(usize),
}

/// Something a design carries that is not a drive, a sensor suite, a gun or
/// software: the general slot for everything else a hull is fitted with.
///
/// Two kinds in practice, told apart by `power`. A feature that draws Power
/// is a system the engineer can switch -- a Harrier's holographic hull, 100
/// Power while it runs -- and appears on the power board. A feature that
/// draws none is a fitting: repair drones are aboard or they are not, and
/// there is nothing to switch.
///
/// `kind` is how the rules find a feature they care about. Most features are
/// flavour and a power draw, and leave it unset.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS)]
#[ts(optional_fields)]
pub struct ShipFeature {
  pub name: String,
  /// What it draws while running. Zero for a fitting with no switch.
  #[serde(default)]
  pub power: u32,
  /// Whether the ship starts with it running. Only means anything for a
  /// feature that draws Power and so has a switch.
  #[serde(default)]
  pub default_on: bool,
  /// What the rules know this feature as, where they know it at all.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub kind: Option<FeatureKind>,
}

/// What a hull carries to shoot: missiles, torpedoes and sandcaster barrels.
///
/// Canon ships state these in their Ammunition line -- "Missile Storage (60
/// missiles)", "Sandcaster Barrels x 20" -- and the tonnage is bought like
/// any other system. A design that says nothing gets a sensible load for
/// what it is armed with (see [`Magazine::for_design`]).
///
/// Every type of missile and torpedo besides the standard one (see [`Warhead`])
/// has a count of its own, left off the wire at zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, TS)]
pub struct Magazine {
  /// Standard missiles. Where the counts are a mount's capacity, this is the
  /// places for missiles of any type.
  #[serde(default)]
  pub missiles: u32,
  /// Standard torpedoes, or places for torpedoes of any type.
  #[serde(default)]
  pub torpedoes: u32,
  /// Sandcaster barrels, one spent per cloud dispersed.
  #[serde(default)]
  pub sand: u32,
  /// Rounds for railgun and mass driver spinal mounts, one spent per attack.
  /// A railgun spinal comes with five and a stated magazine adds to them
  /// (High Guard p. 36); a mass driver's are 50 tons each and come only as
  /// stated (p. 35). They feed the spinal straight from stores, so no mount
  /// holds any. Omitted from the wire at zero.
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub rounds: u32,
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub advanced_missiles: u32,
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub long_range_missiles: u32,
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub ion_missiles: u32,
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub nuclear_missiles: u32,
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub advanced_torpedoes: u32,
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub ion_torpedoes: u32,
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub nuclear_torpedoes: u32,
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub bomb_pumped_torpedoes: u32,
  #[serde(default, skip_serializing_if = "is_zero_u32")]
  pub plasma_torpedoes: u32,
}

impl Magazine {
  /// Whether the design said nothing at all.
  #[must_use]
  pub fn is_empty(&self) -> bool {
    *self == Magazine::default()
  }

  /// Everything a design carries: its mounts' loads and its stores together.
  ///
  /// A design that states a magazine carries that; one that does not carries
  /// what [`Magazine::for_weapons`] gives its armament.
  #[must_use]
  pub fn for_design(design: &ShipDesignTemplate) -> Magazine {
    Magazine::stated_or_usual(design.magazine, &design.weapons, design.displacement)
  }

  /// `stated` with the rounds every railgun spinal comes with, or the usual
  /// load for `weapons` when nothing is stated.
  fn stated_or_usual(stated: Magazine, weapons: &[Weapon], displacement: u32) -> Magazine {
    if stated.is_empty() {
      return Magazine::for_weapons(weapons, displacement);
    }
    Magazine {
      rounds: stated.rounds.saturating_add(weapons.iter().map(built_in_rounds).sum::<u32>()),
      ..stated
    }
  }

  /// What an armament carries when its design's write-up does not say.
  ///
  /// Twelve missiles per rack, twenty barrels per sandcaster and three
  /// torpedoes per launcher, which is what the small ships that do state a
  /// magazine carry -- or the mount's own load, where the book gives it more
  /// (a barbette's 25 missiles, a bay's twelve salvos). What the mounts cannot
  /// hold is stores.
  #[must_use]
  pub fn for_weapons(weapons: &[Weapon], displacement: u32) -> Magazine {
    weapons.iter().fold(Magazine::default(), |total, weapon| {
      let mounts = u32::from(weapon.mounts());
      let capacity = mount_capacity(weapon, displacement);
      total.plus(Magazine {
        missiles: capacity
          .missiles
          .max(12 * u32::from(weapon.count_of(WeaponType::Missile)) * mounts),
        torpedoes: capacity
          .torpedoes
          .max(3 * u32::from(weapon.count_of(WeaponType::Torpedo)) * mounts),
        sand: capacity.sand.max(20 * u32::from(weapon.count_of(WeaponType::Sand)) * mounts),
        rounds: built_in_rounds(weapon),
        ..Magazine::default()
      })
    })
  }

  /// Counts the munitions a gun can use.
  ///
  /// # Arguments
  /// * `kind` - The gun.
  ///
  /// # Returns
  /// How many there are, of every type together. Zero for a gun that uses none.
  #[must_use]
  pub fn of(&self, kind: WeaponType) -> u32 {
    if kind == WeaponType::Sand {
      return self.sand;
    }
    Warhead::for_kind(kind)
      .iter()
      .fold(0, |total: u32, warhead| total.saturating_add(self.count(kind, *warhead)))
  }

  /// Counts one type of missile or torpedo.
  ///
  /// # Arguments
  /// * `kind` - Missile or torpedo.
  /// * `warhead` - The type.
  ///
  /// # Returns
  /// How many there are. Zero for a type the weapon can't fire.
  #[must_use]
  pub fn count(mut self, kind: WeaponType, warhead: Warhead) -> u32 {
    self.count_mut(kind, warhead).map_or(0, |count| *count)
  }

  /// The count of one type of missile or torpedo, for spending or filling.
  ///
  /// # Arguments
  /// * `kind` - Missile or torpedo.
  /// * `warhead` - The type.
  ///
  /// # Returns
  /// The count, or `None` for a type the weapon can't fire.
  pub fn count_mut(&mut self, kind: WeaponType, warhead: Warhead) -> Option<&mut u32> {
    match kind {
      WeaponType::Missile => match warhead {
        Warhead::Standard => Some(&mut self.missiles),
        Warhead::Advanced => Some(&mut self.advanced_missiles),
        Warhead::LongRange => Some(&mut self.long_range_missiles),
        Warhead::Ion => Some(&mut self.ion_missiles),
        Warhead::Nuclear => Some(&mut self.nuclear_missiles),
        Warhead::BombPumped | Warhead::Plasma => None,
      },
      WeaponType::Torpedo => match warhead {
        Warhead::Standard => Some(&mut self.torpedoes),
        Warhead::Advanced => Some(&mut self.advanced_torpedoes),
        Warhead::Ion => Some(&mut self.ion_torpedoes),
        Warhead::Nuclear => Some(&mut self.nuclear_torpedoes),
        Warhead::BombPumped => Some(&mut self.bomb_pumped_torpedoes),
        Warhead::Plasma => Some(&mut self.plasma_torpedoes),
        Warhead::LongRange => None,
      },
      WeaponType::Beam
      | WeaponType::Pulse
      | WeaponType::Sand
      | WeaponType::Particle
      | WeaponType::Fusion
      | WeaponType::Plasma
      | WeaponType::Railgun
      | WeaponType::Meson
      | WeaponType::MassDriver
      | WeaponType::Repulsor
      | WeaponType::Ion
      | WeaponType::PointDefense => None,
    }
  }

  /// Lists the types of missile or torpedo here.
  ///
  /// # Arguments
  /// * `kind` - Missile or torpedo.
  ///
  /// # Returns
  /// Each type there are any of and how many, in the order a launcher uses them.
  #[must_use]
  pub fn types(self, kind: WeaponType) -> Vec<(Warhead, u32)> {
    Warhead::for_kind(kind)
      .iter()
      .map(|warhead| (*warhead, self.count(kind, *warhead)))
      .filter(|(_, count)| *count > 0)
      .collect()
  }

  /// Describes the mix of missiles or torpedoes, for the results.
  ///
  /// # Arguments
  /// * `kind` - Missile or torpedo.
  ///
  /// # Returns
  /// The count of each type, "9 standard, 3 ion", or `None` if they are all
  /// standard.
  #[must_use]
  pub fn mix(self, kind: WeaponType) -> Option<String> {
    let types = self.types(kind);
    types.iter().any(|(warhead, _)| !warhead.is_standard()).then(|| {
      types
        .iter()
        .map(|(warhead, count)| format!("{count} {}", warhead.label()))
        .collect::<Vec<_>>()
        .join(", ")
    })
  }

  /// Combines two magazines, count by count.
  ///
  /// # Arguments
  /// * `other` - The other magazine.
  /// * `combine` - Makes one count of this magazine's and the other's.
  ///
  /// # Returns
  /// The combined magazine.
  fn zip(self, other: Magazine, combine: impl Fn(u32, u32) -> u32) -> Magazine {
    Magazine {
      missiles: combine(self.missiles, other.missiles),
      torpedoes: combine(self.torpedoes, other.torpedoes),
      sand: combine(self.sand, other.sand),
      rounds: combine(self.rounds, other.rounds),
      advanced_missiles: combine(self.advanced_missiles, other.advanced_missiles),
      long_range_missiles: combine(self.long_range_missiles, other.long_range_missiles),
      ion_missiles: combine(self.ion_missiles, other.ion_missiles),
      nuclear_missiles: combine(self.nuclear_missiles, other.nuclear_missiles),
      advanced_torpedoes: combine(self.advanced_torpedoes, other.advanced_torpedoes),
      ion_torpedoes: combine(self.ion_torpedoes, other.ion_torpedoes),
      nuclear_torpedoes: combine(self.nuclear_torpedoes, other.nuclear_torpedoes),
      bomb_pumped_torpedoes: combine(self.bomb_pumped_torpedoes, other.bomb_pumped_torpedoes),
      plasma_torpedoes: combine(self.plasma_torpedoes, other.plasma_torpedoes),
    }
  }

  /// Adds two magazines.
  ///
  /// # Arguments
  /// * `other` - What to add.
  ///
  /// # Returns
  /// The two together. A count stops at the largest number it can hold.
  #[must_use]
  pub fn plus(self, other: Magazine) -> Magazine {
    self.zip(other, u32::saturating_add)
  }

  /// Takes one magazine from another.
  ///
  /// # Arguments
  /// * `other` - What to take away.
  ///
  /// # Returns
  /// What is left. No count goes below zero.
  #[must_use]
  pub fn saturating_sub(self, other: Magazine) -> Magazine {
    self.zip(other, u32::saturating_sub)
  }

  /// Adds standard munitions until there are enough to fill some mounts.
  ///
  /// # Arguments
  /// * `capacity` - What the mounts hold.
  ///
  /// # Returns
  /// This magazine, with at least that many missiles, torpedoes and sand
  /// barrels in all.
  #[must_use]
  fn at_least(self, capacity: Magazine) -> Magazine {
    self.plus(capacity.room(self))
  }

  /// Works out how much more fits in a mount, taking this as its capacity.
  ///
  /// # Arguments
  /// * `held` - What the mount holds now.
  ///
  /// # Returns
  /// The free places, for munitions of any type.
  #[must_use]
  pub fn room(self, held: Magazine) -> Magazine {
    Magazine {
      missiles: self.of(WeaponType::Missile).saturating_sub(held.of(WeaponType::Missile)),
      torpedoes: self.of(WeaponType::Torpedo).saturating_sub(held.of(WeaponType::Torpedo)),
      sand: self.sand.saturating_sub(held.sand),
      rounds: self.rounds.saturating_sub(held.rounds),
      ..Magazine::default()
    }
  }

  /// Picks munitions from these stores to fill a mount's free places: standard
  /// ones first, then the other types in the order a launcher uses them.
  ///
  /// # Arguments
  /// * `room` - The free places.
  ///
  /// # Returns
  /// What to take from the stores.
  #[must_use]
  pub fn fill(self, room: Magazine) -> Magazine {
    let mut taken = Magazine {
      sand: self.sand.min(room.sand),
      rounds: self.rounds.min(room.rounds),
      ..Magazine::default()
    };
    for kind in [WeaponType::Missile, WeaponType::Torpedo] {
      let mut left = room.of(kind);
      for (warhead, count) in self.types(kind) {
        let take = count.min(left);
        left -= take;
        if let Some(taken) = taken.count_mut(kind, warhead) {
          *taken = take;
        }
      }
    }
    taken
  }

  /// Picks the munitions a mount goes to sea with: the same mix of types as
  /// the whole stock, in full salvos where they fit, with at least one salvo of
  /// each type while there is room.
  ///
  /// # Arguments
  /// * `weapon` - The mount.
  /// * `capacity` - What it holds.
  ///
  /// # Returns
  /// What to take from this stock.
  #[must_use]
  fn share(self, weapon: &Weapon, capacity: Magazine) -> Magazine {
    let mut taken = Magazine {
      sand: self.sand.min(capacity.sand),
      rounds: self.rounds.min(capacity.rounds),
      ..Magazine::default()
    };
    for kind in [WeaponType::Missile, WeaponType::Torpedo] {
      let types = self.types(kind);
      let stock = self.of(kind);
      let wanted = capacity.of(kind).min(stock);
      let salvo = weapon.full_salvo(kind).max(1);
      let salvos = wanted.div_ceil(salvo);
      let mut given = vec![0_u32; types.len()];
      for _ in 0..salvos {
        // Whichever type is furthest short of its share of the stock.
        let next = types
          .iter()
          .zip(&given)
          .enumerate()
          .filter(|(_, ((_, count), given))| given.saturating_mul(salvo) < *count)
          .max_by_key(|(index, ((_, count), given))| {
            let short = i128::from(*count) * i128::from(salvos) - i128::from(**given) * i128::from(stock);
            (**given == 0, short, std::cmp::Reverse(*index))
          })
          .map(|(index, _)| index);
        let Some(given) = next.and_then(|index| given.get_mut(index)) else {
          break;
        };
        *given += 1;
      }
      let mut left = wanted;
      for ((warhead, count), given) in types.iter().zip(&given) {
        let take = given.saturating_mul(salvo).min(*count).min(left);
        left -= take;
        if let Some(taken) = taken.count_mut(kind, *warhead) {
          *taken = take;
        }
      }
    }
    // A type with less than a full salvo leaves places over.
    let room = capacity.room(taken);
    taken.plus(self.saturating_sub(taken).fill(room))
  }
}

/// The rounds a mount comes with: five for a railgun spinal ("Railgun spinal
/// mounts come equipped with five rounds", High Guard p. 36), none for
/// anything else.
fn built_in_rounds(weapon: &Weapon) -> u32 {
  if weapon.mount.spinal_multiple().is_some() && weapon.has_kind(WeaponType::Railgun) {
    5
  } else {
    0
  }
}

/// Whether a spinal mount of this kind fires rounds from the magazine: the
/// railgun and the mass driver. Energy spinals need only Power.
#[must_use]
pub fn spinal_uses_rounds(kind: WeaponType) -> bool {
  matches!(kind, WeaponType::Railgun | WeaponType::MassDriver)
}

/// The munitions a gun of this kind fires: missiles, torpedoes or sand.
#[must_use]
pub fn uses_munitions(kind: WeaponType) -> bool {
  matches!(kind, WeaponType::Missile | WeaponType::Torpedo | WeaponType::Sand)
}

/// What a mount holds ready to fire, for every mount in the entry.
///
/// "Each turret with one or more missile racks holds 12 missiles (missile
/// racks on Firmpoints hold four missiles)" (High Guard p. 28; Core Rulebook
/// p. 168), so the load is the turret's, however many racks share it. The same
/// for sandcasters: twenty canisters a turret, four on a Firmpoint (High Guard
/// p. 29; Core Rulebook p. 168). A barbette holds five salvos, 25 missiles
/// (p. 31), a torpedo barbette three torpedoes (p. 31), and a bay twelve full
/// salvos (pp. 33-34). A hull under 100 tons mounts on Firmpoints. A fixed
/// mount loads as a turret does.
#[must_use]
pub fn mount_capacity(weapon: &Weapon, displacement: u32) -> Magazine {
  let firmpoint = displacement < 100;
  let turret_load = |kind: WeaponType, hardpoint: u32| {
    if weapon.has_kind(kind) {
      if firmpoint {
        4
      } else {
        hardpoint
      }
    } else {
      0
    }
  };
  let salvos = |kind: WeaponType| {
    weapon.firing(kind).map_or(0, |firing| {
      match crate::rules_tables::profile_for(kind, firing.mount).and_then(|profile| profile.salvo) {
        Some(Salvo::Fixed(missiles)) => 12 * u32::from(missiles),
        _ => 0,
      }
    })
  };
  let one = match weapon.mount {
    WeaponMount::Turret | WeaponMount::FixedMount => Magazine {
      missiles: turret_load(WeaponType::Missile, 12),
      torpedoes: 3 * u32::from(weapon.count_of(WeaponType::Torpedo)),
      sand: turret_load(WeaponType::Sand, 20),
      ..Magazine::default()
    },
    WeaponMount::Barbette => Magazine {
      missiles: if weapon.has_kind(WeaponType::Missile) { 25 } else { 0 },
      torpedoes: if weapon.has_kind(WeaponType::Torpedo) { 3 } else { 0 },
      ..Magazine::default()
    },
    WeaponMount::Bay(_) => Magazine {
      missiles: salvos(WeaponType::Missile),
      torpedoes: salvos(WeaponType::Torpedo),
      ..Magazine::default()
    },
    // A spinal's rounds feed it from stores.
    WeaponMount::Battery(_) | WeaponMount::Spinal { .. } => Magazine::default(),
  };
  let mounts = u32::from(weapon.mounts());
  Magazine {
    missiles: one.missiles * mounts,
    torpedoes: one.torpedoes * mounts,
    sand: one.sand * mounts,
    ..Magazine::default()
  }
}

/// A feature the rules reach for by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
pub enum FeatureKind {
  /// Drones that work outside the hull: they let repairs happen during
  /// combat, and are what Auto-Repair software drives (CRB p. 159).
  RepairDrones,
  /// A projected false image of another ship.
  HolographicHull,
  /// A bridge whose stations are displays that suit whoever is at them (High
  /// Guard pp. 51-52). By house rule a player aboard changes role without
  /// losing a round to it, which the table keeps count of.
  HolographicControls,
  /// Internal bays that each hold one craft of up to `craft_tons` (High
  /// Guard p. 61). A craft aboard lives in one of these or a hangar.
  DockingSpace {
    craft_tons: u32,
    #[serde(default = "one_facility")]
    count: u32,
  },
  /// As a docking space, with room to work on the craft (HG p. 61).
  FullHangar {
    craft_tons: u32,
    #[serde(default = "one_facility")]
    count: u32,
  },
  /// Launches up to ten craft of up to `craft_tons` a round (HG pp. 61-62,
  /// and the HG FAQ for the rate). Draws Power: an unpowered tube launches
  /// nothing, and the carrier falls back to her docking spaces.
  LaunchTube {
    craft_tons: u32,
    #[serde(default = "one_facility")]
    count: u32,
  },
  /// Recovers up to ten craft of up to `craft_tons` a round (HG pp. 62-63,
  /// rate from the FAQ), on a Pilot check (p. 104). Draws Power.
  RecoveryDeck {
    craft_tons: u32,
    #[serde(default = "one_facility")]
    count: u32,
  },
  /// An external clamp for a ship of up to `max_tons` (HG p. 57). Read
  /// from designs and shown, but not yet a berth: nothing docks to one.
  DockingClamp {
    max_tons: u32,
    #[serde(default = "one_facility")]
    count: u32,
  },
}

fn one_facility() -> u32 {
  1
}

/// How many craft a launch tube or a recovery deck handles in a round (HG
/// 2022 FAQ p. 3, which raised the deck's one a round to ten).
pub const CRAFT_PER_FACILITY_ROUND: u32 = 10;

/// What a craft of `tons` needs of a berth, tube or deck: one sized at
/// least for it.
fn facility_fits(craft_tons: u32, tons: u32) -> bool {
  craft_tons >= tons
}

/// A flight operation a carrier has under way: a craft on its way out of
/// a berth or into one. While any is under way the carrier is pinned: no
/// Thrust and no attacks (HG p. 61), and so is a craft being recovered.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS)]
pub struct FlightOp {
  pub craft: String,
  pub kind: FlightOpKind,
  /// Rounds to go, counting this one. The craft is out, or aboard, as the
  /// round in which this reaches zero ends.
  pub rounds_left: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
pub enum FlightOpKind {
  /// Out through a launch tube: one round, and nothing is pinned.
  TubeLaunch,
  /// Out through her berth, the carrier having no working tube for her:
  /// D3 rounds (1D at 2,000 tons and up), the carrier pinned (HG p. 61).
  BerthLaunch,
  /// In through a berth, the carrier having no working deck for her: the
  /// same rounds, both ships pinned, and no Pilot check.
  BerthRecovery,
}

impl FlightOpKind {
  /// Whether this operation holds the carrier still.
  #[must_use]
  pub fn pins_carrier(self) -> bool {
    !matches!(self, FlightOpKind::TubeLaunch)
  }
}

/// What a carrier's flight deck can do this round, worked out from her
/// facilities and her Power as the world is sent, so a console or an AI need
/// not re-derive it. `None` on a ship with no berths at all.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, Default, TS)]
pub struct FlightDeck {
  /// Berths of every size: docking spaces and full hangars.
  pub berths: u32,
  /// Berths with nothing in them.
  pub berths_free: u32,
  /// Craft the powered launch tubes release a round, at the largest size
  /// they take. Zero means launching goes through the berths and pins her.
  pub launch_per_round: u32,
  /// Craft the powered recovery decks take a round. Zero means recovery
  /// goes through the berths, pinning both ships, with no Pilot check.
  pub recover_per_round: u32,
  /// The largest craft a powered tube takes, and a powered deck.
  pub tube_tons: u32,
  pub deck_tons: u32,
}

/// One line of a ship's power budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PowerLine {
  pub system: PowerSystem,
  /// What to call it on a console.
  pub label: String,
  /// What it needs to run.
  pub draw: u32,
  /// What the plant can actually give it. Equal to `draw` on a healthy ship;
  /// less when the plant is damaged and the systems ahead of this one in the
  /// priority have taken what there is.
  pub received: u32,
  /// Whether the engineer has left it switched on.
  pub online: bool,
  /// Whether it only draws at the moment it is used, as the jump drive does.
  pub on_demand: bool,
}

impl PowerLine {
  /// Whether this system is actually running: switched on and fed.
  ///
  /// The drive is the exception and runs on whatever it is given, at reduced
  /// Thrust. Everything else needs its full draw or does nothing -- a sensor
  /// suite at half power is not half a sensor suite.
  #[must_use]
  pub fn powered(&self) -> bool {
    if !self.online {
      return false;
    }
    match self.system {
      PowerSystem::Maneuver => self.received > 0,
      _ => self.received >= self.draw,
    }
  }
}

/// Whether a bridge station can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, TS)]
pub enum StationStatus {
  #[default]
  Working,
  /// Out for the rest of the round it was hit in and all of the next. The
  /// count is end-of-round ticks left, so it starts at two.
  Disabled(u8),
  /// Out until an engineer repairs it.
  Destroyed,
}

/// One undoable piece of damage, recorded against the severity that did it so
/// a repair can take the most recent back off first.
///
/// A crit's effect is not a function of its severity alone -- a power plant
/// loses a tenth of its rating each time, a sensor suite drops a grade -- so
/// what was lost has to be written down when it is taken, or a repair has
/// nothing to give back.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub enum SystemDamage {
  /// Thrust lost.
  Thrust(u8),
  /// Power lost.
  Power(u32),
  /// Jump rating lost.
  Jump(u8),
  /// The sensor grade held before the hit knocked it down one.
  SensorGrade(Sensors),
  /// Points taken off the ship's attack DM.
  AttackDm(i32),
  /// Weapon mounts switched off, by index.
  WeaponsOff(Vec<usize>),
  /// Mounts of one battery disabled by a large-ship Weapons critical.
  MountsOff { weapon: usize, mounts: u16 },
  /// A bridge station knocked out for a round or two.
  Disabled(BridgeStation),
  /// A bridge station destroyed, and what it was before, so undoing it cannot
  /// bring back a station an earlier hit had already destroyed.
  Destroyed { station: BridgeStation, was: StationStatus },
  /// Computer Bandwidth lost.
  Bandwidth(u32),
}

fn all_stations_working(stations: &[StationStatus; BridgeStation::COUNT]) -> bool {
  stations.iter().all(|status| *status == StationStatus::Working)
}

/// Lists the features a ship of this design starts with switched off, such as a
/// hologram projector. A fitting that draws no Power, like repair drones, has
/// no switch and is left out.
///
/// # Arguments
/// * `design` - The ship's design.
///
/// # Returns
/// The switched-off features, in the design's order, or `None` if the design
/// has none that start off.
fn features_off(design: &ShipDesignTemplate) -> Option<Vec<PowerSystem>> {
  let off: Vec<_> = design
    .features
    .iter()
    .enumerate()
    .filter(|(_, feature)| feature.power > 0 && !feature.default_on)
    .map(|(index, _)| PowerSystem::Feature(index))
    .collect();
  (!off.is_empty()).then_some(off)
}

impl Ship {
  // Nearly every line gives one field its starting value.
  #[allow(clippy::too_many_lines)]
  #[must_use]
  pub fn new(
    name: String, position: Vec3, velocity: Vec3, design: &Arc<ShipDesignTemplate>, crew: Option<Crew>,
    weapons: Option<Vec<Weapon>>,
  ) -> Self {
    let weapons = weapons.map(|weapons| form_batteries(&weapons, design.displacement));
    let num_weapons = weapons.as_ref().map_or(design.weapons.len(), Vec::len);
    let crew = seat_lone_pilot(
      crewed_or_default(crew, design, num_weapons),
      design,
      weapons.as_deref().unwrap_or(&design.weapons),
    );
    let mut ship = Ship {
      name,
      position,
      velocity,
      plan: FlightPlan::default(),
      design: design.clone(),
      weapons,
      current_hull: design.hull,
      current_armor: design.armor,
      current_power: design.power,
      current_maneuver: design.maneuver,
      current_jump: design.jump,
      current_fuel: design.fuel,
      current_crew: design.crew,
      current_sensors: design.sensors,
      current_computer: design.computer,
      active_weapons: vec![true; num_weapons],
      sensor_locks: vec![],
      contacts: vec![],
      active_sensors: true,
      transmitting: false,
      handoff_sensors: false,
      comms_jammed: false,
      team: None,
      squadron: None,
      fleet_orders: None,
      squadron_orders: None,
      crit_level: [0; 11],
      bridge_stations: [StationStatus::Working; BridgeStation::COUNT],
      damage_log: vec![],
      software: design.software.clone(),
      // Everything the ship owns is running when it arrives, as far as the
      // computer can manage: a crew does not undock with the fire control
      // switched off. What will not fit is left for the engineer to sort out.
      software_running: initial_running(design),
      offline: features_off(design),
      disguise: None,
      basic_power_halved: false,
      overload_drive_attempts: 0,
      overload_plant_attempts: 0,
      attack_dm: 0,
      crew: Some(crew),
      dodge_thrust: 0,
      dodge_spent: 0,
      held_still: false,
      under_fire: false,
      safeties_off: false,
      landed: None,
      assist_gunners: false,
      can_jump: false,
      temporary_maneuver: 0,
      temporary_maneuver_rounds: 0,
      temporary_power_multiplier: 1.0,
      temporary_power_rounds: 0,
      last_repair_component: None,
      repair_bonus: 0,
      engineer_action_taken: false,
      evade_boost_used: false,
      leadership_points: 0,
      leadership_rolled: false,
      point_defense_list: vec![],
      point_defense_pool: 0,
      repulsor_pool: 0,
      screen_pool: vec![],
      damper_pool: 0,
      radiation_damped: false,
      bomb_pumped_penalty: 0,
      sand_left: vec![],
      ion_power_loss: 0,
      ion_bandwidth_loss: 0,
      ion_rounds: 0,
      ion_losses: Vec::new(),
      ion_hits: Vec::new(),
      magazine: Magazine::default(),
      loaded: vec![],
      mounts_down: vec![0; num_weapons],
      frozen_watch: design.frozen_watch,
      radiation_hull_lost: 0,
      meson_hull_lost: 0,
      taken: BTreeMap::new(),
      controller: Controller::Human,
      ai_report: None,
      orders: None,
      goal: None,
      post: None,
      post_radius: None,
      embarked: vec![],
      flight_ops: vec![],
      carrier: None,
      rounds_aboard: 0,
      aboard: None,
      reserve: false,
      pinned: false,
      flight_deck: None,
    };
    ship.stock(ship.full_stock());
    ship
  }

  /// Everything this ship carries fresh from the yard: the design's stated
  /// magazine, or what its armament carries when the design says nothing.
  ///
  /// A ship with an armament of her own carries at least what her mounts hold:
  /// the design's magazine was stated for other weapons, and may leave out
  /// what hers fire.
  ///
  /// # Returns
  /// The whole stock, for the mounts and stores together.
  #[must_use]
  pub fn full_stock(&self) -> Magazine {
    let displacement = self.design.displacement;
    let stock = Magazine::stated_or_usual(self.design.magazine, self.weapons(), displacement);
    let loads = self.weapons.iter().flatten().fold(Magazine::default(), |loads, weapon| {
      loads.plus(mount_capacity(weapon, displacement))
    });
    stock.at_least(loads)
  }

  /// Puts a stock of munitions aboard: each mount is filled in order, with the
  /// same mix of types as the stock, and the rest goes to stores. A stated
  /// magazine is the ship's whole stock, so no design carries more or less than
  /// it says.
  ///
  /// # Arguments
  /// * `total` - Everything she is to carry.
  pub fn stock(&mut self, total: Magazine) {
    let displacement = self.design.displacement;
    let mut left = total;
    let loaded: Vec<Magazine> = self
      .weapons()
      .iter()
      .map(|weapon| {
        let load = left.share(weapon, mount_capacity(weapon, displacement));
        left = left.saturating_sub(load);
        load
      })
      .collect();
    self.loaded = loaded;
    self.magazine = left;
  }

  /// What mount `weapon_id` holds ready to fire.
  #[must_use]
  pub fn loaded(&self, weapon_id: usize) -> Magazine {
    self.loaded.get(weapon_id).copied().unwrap_or_default()
  }

  /// What mount `weapon_id` holds when full.
  #[must_use]
  pub fn capacity(&self, weapon_id: usize) -> Magazine {
    self
      .weapons()
      .get(weapon_id)
      .map_or_default(|weapon| mount_capacity(weapon, self.design.displacement))
  }

  /// Everything aboard: every mount's load and the stores.
  #[must_use]
  pub fn aboard(&self) -> Magazine {
    self.loaded.iter().fold(self.magazine, |total, load| total.plus(*load))
  }

  /// Whether a Reload on a mount would put anything in it.
  ///
  /// # Arguments
  /// * `weapon_id` - The mount.
  /// * `warhead` - The type of missile or torpedo to load it with, or `None`
  ///   to fill it with whatever there is.
  ///
  /// # Returns
  /// Whether stores hold something it has a place for, or could make one for.
  #[must_use]
  pub fn can_reload(&self, weapon_id: usize, warhead: Option<Warhead>) -> bool {
    !self.reload_from(self.magazine, weapon_id, warhead).0.is_empty()
  }

  /// Works out what reloading a mount moves. It fills the mount's free places,
  /// with standard missiles and torpedoes first. If the gunner asks for one
  /// type, the mount takes as many of that as it can hold, and what is in the
  /// way goes back to stores.
  ///
  /// # Arguments
  /// * `stores` - Where the munitions come from: her own stores, or her
  ///   carrier's.
  /// * `weapon_id` - The mount.
  /// * `warhead` - The type asked for, if any. Without any of it in stores,
  ///   it is as if none had been asked for.
  ///
  /// # Returns
  /// What the mount takes from stores, and what it puts back.
  #[must_use]
  pub fn reload_from(&self, stores: Magazine, weapon_id: usize, warhead: Option<Warhead>) -> (Magazine, Magazine) {
    let capacity = self.capacity(weapon_id);
    let held = self.loaded(weapon_id);
    let mut taken = Magazine::default();
    let mut returned = Magazine::default();
    if let Some(warhead) = warhead {
      for kind in [WeaponType::Missile, WeaponType::Torpedo] {
        let places = capacity.of(kind).saturating_sub(held.count(kind, warhead));
        let wanted = stores.count(kind, warhead).min(places);
        if let Some(taken) = taken.count_mut(kind, warhead) {
          *taken = wanted;
        }
        let mut in_the_way = wanted.saturating_sub(capacity.room(held).of(kind));
        for (other, count) in held.types(kind).into_iter().filter(|(other, _)| *other != warhead) {
          let back = count.min(in_the_way);
          in_the_way -= back;
          if let Some(returned) = returned.count_mut(kind, other) {
            *returned = back;
          }
        }
      }
    }
    let after = held.plus(taken).saturating_sub(returned);
    let rest = stores.saturating_sub(taken).fill(capacity.room(after));
    (taken.plus(rest), returned)
  }

  /// Gunners beyond the mounts: the crew's `gunnery` list is index-aligned
  /// with the mounts, so its entries past the last are gunners with no mount
  /// of their own, free to reload one.
  #[must_use]
  pub fn spare_gunners(&self) -> usize {
    self.get_crew().gunners().saturating_sub(self.weapons().len())
  }

  /// Says how the pilot could fire a mount from the helm, whoever else may be
  /// at it.
  ///
  /// "A pilot may fire any weapons in a single turret at DM-2 to the attack
  /// roll or weapons noted as being in fixed mounts" (Core Rulebook, Attack
  /// Step). [`Ship::pilot_firing_dm`] gives the DM. A battery of turrets is
  /// several turrets, so it is not a pilot's to fire.
  ///
  /// # Arguments
  /// * `weapon_id` - The mount, as an index into the ship's weapons.
  ///
  /// # Returns
  /// The kind of mount it is to the pilot, or `None` if the pilot cannot fire
  /// it, the pilot's station is out, or there is no such mount.
  #[must_use]
  pub fn pilot_guns(&self, weapon_id: usize) -> Option<PilotGuns> {
    if !self.station_working(BridgeStation::Pilot) {
      return None;
    }
    PilotGuns::of(self.weapons().get(weapon_id)?)
  }

  /// Says whether the pilot is doing more than firing this round.
  ///
  /// # Returns
  /// True if the ship burns this round, or the pilot holds back Thrust to
  /// dodge or is assisting the gunners. A ship that only coasts, falls or
  /// stays landed leaves the pilot free, and so does one whose drive can
  /// give no thrust.
  #[must_use]
  pub fn pilot_is_flying(&self) -> bool {
    let moving = !self.pinned
      && self.station_working(BridgeStation::Pilot)
      && (self.dodge_thrust > 0
        || (self.can_accelerate() && self.max_acceleration() > 0 && self.plan.burns_within(DELTA_TIME)));
    moving || self.get_assist_gunners()
  }

  /// Gives the DM on the pilot's attack rolls this round, with a turret or a
  /// fixed mount.
  ///
  /// The book has DM-2 on every attack a pilot makes. Callisto asks it only
  /// of a pilot who is also flying (see FAQ.md).
  ///
  /// # Returns
  /// -2 if the pilot is also flying, otherwise 0.
  #[must_use]
  pub fn pilot_firing_dm(&self) -> i32 {
    if self.pilot_is_flying() {
      -2
    } else {
      0
    }
  }

  /// Works out the skill a mount would be fired with this round, for judging
  /// a shot before it is ordered.
  ///
  /// # Arguments
  /// * `weapon_id` - The mount, as an index into the ship's weapons.
  ///
  /// # Returns
  /// The skill of the mount's gunner, else of a running Virtual Gunner, else
  /// of the pilot with the DM for also flying. 0 if none of them can fire it.
  #[must_use]
  pub fn expected_gunnery(&self, weapon_id: usize) -> i32 {
    let crew = self.get_crew();
    if crew.has_gunner(weapon_id) {
      return i32::from(crew.get_gunnery(weapon_id));
    }
    if let Some(level) = self.running_level(SoftwareKind::VirtualGunner) {
      return i32::from(level);
    }
    self
      .pilot_guns(weapon_id)
      .map_or(0, |_| i32::from(crew.get_pilot_gunnery()) + self.pilot_firing_dm())
  }

  /// Reset every current value to what the design says, discarding damage.
  ///
  /// `fixup_current_values` raises a current value to the design's but never
  /// lowers it, so that loading an undamaged ship fills the blanks in. That is
  /// wrong when the *design itself* changes: re-pointing a ship at a smaller
  /// hull left it with the larger one's hull, thrust and sensors, and the ship
  /// went on flying at a rating its new design cannot reach.
  pub fn reset_current_values_to_design(&mut self) {
    self.current_hull = self.design.hull;
    self.current_armor = self.design.armor;
    self.current_power = self.design.power;
    self.current_maneuver = self.design.maneuver;
    self.current_jump = self.design.jump;
    self.current_fuel = self.design.fuel;
    self.current_crew = self.design.crew;
    self.current_sensors = self.design.sensors;
    self.current_computer = self.design.computer;
    self.stock(self.full_stock());
    self.resolve_crew();
    self.active_weapons = vec![true; self.weapons().len()];
    self.mounts_down = vec![0; self.weapons().len()];
    self.frozen_watch = self.design.frozen_watch;
    self.radiation_hull_lost = 0;
    self.meson_hull_lost = 0;
    self.crit_level = [0; 11];
    self.bridge_stations = [StationStatus::Working; BridgeStation::COUNT];
    self.damage_log.clear();
    self.attack_dm = 0;
    self.dodge_thrust = 0;
    self.dodge_spent = 0;
    self.held_still = false;
    self.flight_ops.clear();
    self.pinned = false;
    for craft in &mut self.embarked {
      craft.reset_current_values_to_design();
    }
    self.stow_embarked();
  }

  pub fn fixup_current_values(&mut self) {
    self.fixup_own_values();
    // The craft aboard arrive whole too, and in their berths.
    for craft in &mut self.embarked {
      craft.fixup_own_values();
    }
    self.stow_embarked();
  }

  /// Settle every craft aboard into her berth: at the carrier's position
  /// and velocity, on her team if she had none, with no plan, no contacts
  /// and nothing pending. The scenario-file `aboard` marker is spent.
  pub fn stow_embarked(&mut self) {
    let (name, position, velocity, team) = (self.name.clone(), self.position, self.velocity, self.team);
    for craft in &mut self.embarked {
      craft.position = position;
      craft.velocity = velocity;
      craft.plan = FlightPlan::default();
      craft.contacts.clear();
      craft.sensor_locks.clear();
      craft.reset_pilot_actions();
      craft.carrier = Some(name.clone());
      craft.aboard = None;
      craft.pinned = false;
      craft.flight_ops.clear();
      craft.embarked.clear();
      if craft.team.is_none() {
        craft.team = team;
      }
    }
  }

  fn fixup_own_values(&mut self) {
    self.current_hull = u32::max(self.current_hull, self.design.hull);
    self.current_armor = u32::max(self.current_armor, self.design.armor);
    self.current_power = u32::max(self.current_power, self.design.power);
    self.current_maneuver = u8::max(self.current_maneuver, self.design.maneuver);
    self.current_jump = u8::max(self.current_jump, self.design.jump);
    self.current_fuel = u32::max(self.current_fuel, self.design.fuel);
    self.current_crew = u32::max(self.current_crew, self.design.crew);
    self.current_sensors = Sensors::max(self.current_sensors, self.design.sensors);
    self.current_computer = u32::max(self.current_computer, self.design.computer);
    // The same for software: a scenario states none, and a ship with an
    // empty list has nothing to run and refuses every order to run it --
    // while the console, which falls back to the design's list, shows a
    // computer full of programs that cannot be switched on.
    if self.software.is_empty() {
      self.software.clone_from(&self.design.software);
      self.software_running = initial_running(&self.design);
    }
    // A file that does not say what is switched off means what the design
    // does: a hologram projector it leaves out is off, not on.
    if self.offline.is_none() {
      self.offline = features_off(&self.design);
    }
    // A scenario's own armament is split into batteries as a design's is.
    if let Some(weapons) = self.weapons.take() {
      self.weapons = Some(form_batteries(&weapons, self.design.displacement));
    }
    // A ship read from a scenario has no magazine on the wire, and serde
    // fills zeros -- which would put every scenario ship to sea with empty
    // racks. An empty magazine here means "not stated", so it is loaded from
    // the design the same way a new ship's is.
    //
    // A ship written before mounts held loads states no `loaded`, and its
    // magazine is then its whole stock, filled into the mounts first. One
    // whose mounts no longer line up with its armament was re-armed, and goes
    // to sea fully stocked.
    if self.loaded.len() != self.weapons().len() {
      let total = if self.loaded.is_empty() && !self.magazine.is_empty() {
        self.magazine
      } else {
        self.full_stock()
      };
      self.stock(total);
    }
    self.resolve_crew();
    self.active_weapons = vec![true; self.weapons().len()];
    // Damage is not carried in: a ship arrives whole, as its criticals do.
    self.mounts_down = vec![0; self.weapons().len()];
    self.frozen_watch = u32::max(self.frozen_watch, self.design.frozen_watch);
    self.radiation_hull_lost = 0;
    self.meson_hull_lost = 0;
    self.crit_level = [0; 11];
    self.bridge_stations = [StationStatus::Working; BridgeStation::COUNT];
    self.damage_log.clear();
    self.attack_dm = 0;
    self.dodge_thrust = 0;
  }

  /// Set the flight plan for this ship.
  ///
  /// # Errors
  ///
  /// Returns 'Err' if the flight plan has an acceleration greater than the ship's capabilities at this point in time.
  pub fn set_flight_plan(&mut self, new_plan: &FlightPlan) -> Result<(), String> {
    // First validate the plan to make sure its legal.
    // Its legal as long as the magnitudes in the flight plan are less than the max of the maneuverability rating
    // and the powerplant rating.
    // We use the current maneuverability rating in case the ship took damage
    let max_accel = f64::from(self.max_acceleration()) * G;
    debug!(
      "(Ship.set_flight_plan) ship: {}, max_accel: {} new_plan: {:?} with magnitude on first accel of {}",
      self.name,
      max_accel,
      new_plan,
      new_plan.burn().magnitude()
    );
    match new_plan.within_limit(max_accel) {
      Ok(()) => {
        self.plan = new_plan.clone();
        Ok(())
      }
      Err(1) => Err("Flight plan has first acceleration that exceeds max acceleration".to_string()),
      Err(2) => Err("Flight plan has second acceleration that exceeds max acceleration".to_string()),
      Err(burn) => Err(format!("Flight plan has burn {burn} that exceeds max acceleration")),
    }
  }

  /// Helper function when you just want the current acceleration. Avoids having to take apart the flight plan
  /// outside this impl.
  #[must_use]
  pub fn get_acceleration(&self) -> Vec3 {
    self.plan.burn()
  }

  #[must_use]
  pub fn max_acceleration(&self) -> u8 {
    // Weapons, sensors and basic systems are all drawing on the same plant,
    // so what is left after them is what the drive has to work with. An
    // engineer short of Power can shut something down to get thrust back.
    let power_limit = self.design.thrust_from_power(self.power_for_drive());
    let maneuver_limit = self.current_maneuver;

    // TODO: Remove this once using a match doesn't trigger the warning about attributes on expressions being experimental.
    #[allow(clippy::comparison_chain)]
    if power_limit == maneuver_limit {
      tracing::trace!(
        "(Ship.max_acceleration) Ship {} limited in max acceleration by both power and maneuver at {}.",
        self.name,
        power_limit
      );
    } else if power_limit > maneuver_limit {
      tracing::trace!(
        "(Ship.max_acceleration) Ship {} limited in max acceleration by maneuver {}.",
        self.name,
        maneuver_limit
      );
    } else {
      tracing::trace!(
        "(Ship.max_acceleration) Ship {} limited in max acceleration by power {}.",
        self.name,
        power_limit
      );
    }

    // Making a decision here that temporary_maneuver also gives you extra power somehow.  Otherwise its
    // not very useful.  Might want to undo that later.
    u8::min(power_limit, maneuver_limit).saturating_sub(self.dodge_thrust + u8::from(self.assist_gunners))
      + self.temporary_maneuver
  }

  #[must_use]
  pub fn get_current_hull_points(&self) -> u32 {
    self.current_hull
  }

  #[must_use]
  pub fn get_max_hull_points(&self) -> u32 {
    self.design.hull
  }

  pub fn set_hull_points(&mut self, new_hull: u32) {
    self.current_hull = new_hull;
  }

  #[must_use]
  pub fn get_current_armor(&self) -> u32 {
    self.current_armor
  }

  /// This ship's armament: its own if it was given one, otherwise its design's.
  #[must_use]
  pub fn weapons(&self) -> &[Weapon] {
    self.weapons.as_deref().unwrap_or(&self.design.weapons)
  }

  /// Replace this ship's armament.  `None` reverts it to the design's weapons.
  /// Callers must follow this with [`Ship::fixup_current_values`] so
  /// `active_weapons` matches the new list.
  pub fn set_weapons(&mut self, weapons: Option<Vec<Weapon>>) {
    self.weapons = weapons;
  }

  #[must_use]
  pub fn get_weapon(&self, weapon_id: usize) -> &Weapon {
    &self.weapons()[weapon_id]
  }

  #[must_use]
  /// The crew aboard. An unresolved crew reads as untrained rather than
  /// panicking; `fixup_current_values` resolves it on every load path.
  pub fn get_crew(&self) -> &Crew {
    static UNTRAINED: std::sync::LazyLock<Crew> = std::sync::LazyLock::new(Crew::new);
    self.crew.as_ref().unwrap_or(&UNTRAINED)
  }

  pub fn get_crew_mut(&mut self) -> &mut Crew {
    self.crew.get_or_insert_with(Crew::new)
  }

  pub fn set_crew(&mut self, crew: Crew) {
    self.crew = Some(crew);
  }

  /// Fill in the crew from the design when the scenario did not name one.
  ///
  /// Idempotent, and never replaces a crew: a scenario that states its own
  /// keeps it. Falls back to untrained so `crew` is `Some` from here on.
  ///
  /// A crew arrived at this way mans every mount, at skill 0 where nothing
  /// better is stated: a ship nobody has written a crew for is a crewed ship
  /// whose names we do not know, not a derelict with empty gun positions.
  /// Leaving a seat deliberately empty is something a scenario says by
  /// giving a crew with a shorter gunnery list than the ship has mounts.
  ///
  /// On a one-seat craft the pilot is the gunner, whichever way the crew was
  /// arrived at: see [`seat_lone_pilot`].
  fn resolve_crew(&mut self) {
    let crew = crewed_or_default(self.crew.take(), &self.design, self.weapons().len());
    self.crew = Some(seat_lone_pilot(crew, &self.design, self.weapons()));
  }

  pub fn enable_jump(&mut self) {
    self.can_jump = true;
  }

  /// Clear of gravity wells, with astrogation and the computer to plot it.
  #[must_use]
  pub fn can_jump(&self) -> bool {
    self.can_jump
      && self.station_working(BridgeStation::Astrogation)
      && self.station_working(BridgeStation::Computer)
      && self.jump_powered()
      && self.running_level(SoftwareKind::JumpControl).is_some_and(|level| level > 0)
  }

  #[must_use]
  pub fn station_status(&self, station: BridgeStation) -> StationStatus {
    self.bridge_stations[station as usize]
  }

  #[must_use]
  pub fn station_working(&self, station: BridgeStation) -> bool {
    self.station_status(station) == StationStatus::Working
  }

  /// Knock a station out for the rest of this round and all of the next. A
  /// destroyed station stays destroyed.
  pub fn disable_station(&mut self, station: BridgeStation) {
    if self.station_status(station) != StationStatus::Destroyed {
      self.bridge_stations[station as usize] = StationStatus::Disabled(2);
    }
  }

  pub fn destroy_station(&mut self, station: BridgeStation) {
    self.bridge_stations[station as usize] = StationStatus::Destroyed;
  }

  /// Count disabled stations down at the end of a round.
  pub fn tick_bridge_stations(&mut self) {
    for status in &mut self.bridge_stations {
      if let StationStatus::Disabled(rounds) = status {
        *status = if *rounds <= 1 {
          StationStatus::Working
        } else {
          StationStatus::Disabled(*rounds - 1)
        };
      }
    }
  }

  /// Note what a hit at `level` took from `system`, so a repair can give it
  /// back.
  pub fn record_damage(&mut self, system: ShipSystem, level: u8, damage: SystemDamage) {
    self.damage_log.push((system, level, damage));
  }

  /// A bridge hit at `level` disables `station`, recorded for repair.
  pub fn bridge_hit_disable(&mut self, level: u8, station: BridgeStation) {
    self.record_damage(ShipSystem::Bridge, level, SystemDamage::Disabled(station));
    self.disable_station(station);
  }

  /// A bridge hit at `level` destroys `station`, recorded for repair.
  pub fn bridge_hit_destroy(&mut self, level: u8, station: BridgeStation) {
    let was = self.station_status(station);
    self.record_damage(ShipSystem::Bridge, level, SystemDamage::Destroyed { station, was });
    self.destroy_station(station);
  }

  /// A bridge hit at `level` cuts Bandwidth to `bandwidth`, recorded for repair.
  ///
  /// Software that no longer fits stops running, but is not forgotten: see
  /// [`effective_software`](Self::effective_software). Repairing the computer
  /// brings back whatever fits again, which is what a crew would see.
  pub fn bridge_hit_bandwidth(&mut self, level: u8, bandwidth: u32) {
    let lost = self.current_computer.saturating_sub(bandwidth);
    self.record_damage(ShipSystem::Bridge, level, SystemDamage::Bandwidth(lost));
    self.current_computer = bandwidth;
  }

  /// Undo the damage a system took above severity `level`, most recent first,
  /// for a repair that has just brought it down to that level. Returns what
  /// came back, to tell the engineer.
  ///
  /// Nothing is capped above the design: a repair restores what a hit took,
  /// and cannot build a better ship than the yard did.
  pub fn undo_damage(&mut self, system: ShipSystem, level: u8) -> Vec<String> {
    // Newest first, and only this system's: another system's damage may have
    // landed in between, and is not this engineer's to undo.
    let mut undoing = Vec::new();
    let mut index = self.damage_log.len();
    while index > 0 {
      index -= 1;
      if self.damage_log[index].0 == system && self.damage_log[index].1 > level {
        undoing.push(self.damage_log.remove(index).2);
      }
    }

    let mut restored = Vec::new();
    for damage in undoing {
      match damage {
        SystemDamage::Thrust(lost) => {
          self.current_maneuver = (self.current_maneuver + lost).min(self.design.maneuver);
          restored.push(format!("thrust back to {}", self.current_maneuver));
        }
        SystemDamage::Power(lost) => {
          self.current_power = (self.current_power + lost).min(self.design.power);
          restored.push(format!("power back to {}", self.current_power));
        }
        SystemDamage::Jump(lost) => {
          self.current_jump = (self.current_jump + lost).min(self.design.jump);
          restored.push(format!("jump back to {}", self.current_jump));
        }
        SystemDamage::SensorGrade(was) => {
          self.current_sensors = Sensors::max(self.current_sensors, was);
          restored.push(format!("sensors back to {}", String::from(self.current_sensors)));
        }
        SystemDamage::AttackDm(lost) => {
          self.attack_dm += lost;
          restored.push("attack DM restored".to_string());
        }
        SystemDamage::WeaponsOff(indices) => {
          for index in indices {
            if let Some(active) = self.active_weapons.get_mut(index) {
              *active = true;
            }
          }
          restored.push("weapons back online".to_string());
        }
        // A battery whose last mounts were disabled was switched off with
        // them, so bringing any back brings it back.
        SystemDamage::MountsOff { weapon, mounts } => {
          if let Some(down) = self.mounts_down.get_mut(weapon) {
            *down = down.saturating_sub(mounts);
            if let Some(active) = self.active_weapons.get_mut(weapon) {
              *active = true;
            }
          }
          restored.push(format!(
            "{mounts} mount{} of {} back online",
            if mounts == 1 { "" } else { "s" },
            self.weapons().get(weapon).map_or_else(|| "a weapon".to_string(), String::from)
          ));
        }
        SystemDamage::Disabled(station) => {
          if matches!(self.station_status(station), StationStatus::Disabled(_)) {
            self.bridge_stations[station as usize] = StationStatus::Working;
            restored.push(format!("{station} station back up"));
          }
        }
        // Back to working unless an earlier hit had already destroyed it. A
        // disable from before is not put back: it would have run out by now.
        SystemDamage::Destroyed { station, was } => {
          if was != StationStatus::Destroyed {
            self.bridge_stations[station as usize] = StationStatus::Working;
            restored.push(format!("{station} station working again"));
          }
        }
        SystemDamage::Bandwidth(lost) => {
          self.current_computer = (self.current_computer + lost).min(self.design.computer);
          restored.push(format!("computer Bandwidth back to {}", self.current_computer));
        }
      }
    }
    restored
  }

  /// Whether the flight plan can be flown: it takes both the pilot and the
  /// computer.
  #[must_use]
  pub fn can_accelerate(&self) -> bool {
    self.station_working(BridgeStation::Pilot) && self.station_working(BridgeStation::Computer)
  }

  /// The first station a sensor hand-off needs that is out, at either end:
  /// comms to pass the picture, and the computer to handle it.
  #[must_use]
  pub fn handoff_station_down(&self) -> Option<BridgeStation> {
    [BridgeStation::Comms, BridgeStation::Computer]
      .into_iter()
      .find(|station| !self.station_working(*station))
  }

  /// Whether the ship is actually radiating. The crew can want to, but not with
  /// the comms station out.
  #[must_use]
  pub fn is_transmitting(&self) -> bool {
    self.transmitting && self.station_working(BridgeStation::Comms)
  }

  /// Power the drive is actually getting.
  #[must_use]
  pub fn power_for_drive(&self) -> u32 {
    self
      .unnamed_power_lines()
      .iter()
      .find(|line| line.system == PowerSystem::Maneuver && line.online)
      .map_or(0, |line| line.received)
  }

  /// The thrust this ship is applying, in whole G, for the detection tables.
  ///
  /// "Target is operating manoeuvre drive: +1 per Thrust". A flight plan may
  /// carry two accelerations with separate durations; the louder of the two is
  /// what a sensop notices, so the maximum magnitude is used rather than an
  /// average. Rounded down, so a ship drifting under 1G contributes nothing.
  #[must_use]
  pub fn thrust_in_g(&self) -> u8 {
    let first = self.plan.first().0.magnitude();
    let second = self.plan.second().map_or(0.0, |accel| accel.0.magnitude());
    let loudest = first.max(second);

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let g = (loudest / crate::entity::G).floor().clamp(0.0, f64::from(u8::MAX)) as u8;
    g
  }

  /// Total severity of the critical hits this ship has taken.
  ///
  /// "Stealthed target has been damaged and emits heat: +1 per Severity".
  /// Summed across every system, and cleared with the rest of `crit_level` on
  /// repair or reset.
  #[must_use]
  pub fn total_crit_severity(&self) -> u16 {
    self.crit_level.iter().map(|level| u16::from(*level)).sum()
  }

  /// The mounts of weapon `weapon_id` still able to fire, defend and draw
  /// Power: its count, less any a large-ship Weapons critical took, and none
  /// while the weapon is switched off.
  #[must_use]
  pub fn live_mounts(&self, weapon_id: usize) -> u16 {
    if !self.active_weapons.get(weapon_id).copied().unwrap_or(false) {
      return 0;
    }
    let mounts = self.weapons().get(weapon_id).map_or(0, Weapon::mounts);
    mounts.saturating_sub(self.mounts_down.get(weapon_id).copied().unwrap_or(0))
  }

  /// Knock `mounts` of weapon `weapon_id` out: disabled ones are recorded
  /// against the Weapon system at `level` so a repair brings them back,
  /// destroyed ones are gone. A weapon with no mount left is switched off.
  /// Returns how many were taken.
  pub fn lose_mounts(&mut self, weapon_id: usize, mounts: u16, level: u8, destroyed: bool) -> u16 {
    let lost = mounts.min(self.live_mounts(weapon_id));
    if lost == 0 {
      return 0;
    }
    if self.mounts_down.len() < self.weapons().len() {
      self.mounts_down.resize(self.weapons().len(), 0);
    }
    self.mounts_down[weapon_id] += lost;
    if !destroyed {
      self.record_damage(
        ShipSystem::Weapon,
        level,
        SystemDamage::MountsOff {
          weapon: weapon_id,
          mounts: lost,
        },
      );
    }
    if self.live_mounts(weapon_id) == 0 {
      self.active_weapons[weapon_id] = false;
    }
    lost
  }

  /// The ship's crew as hundredths of its complement, 100 when whole. A
  /// design with no crew counts as whole.
  #[must_use]
  pub fn crew_percent(&self) -> u32 {
    if self.design.crew == 0 {
      100
    } else {
      u32::try_from(u64::from(self.current_crew) * 100 / u64::from(self.design.crew)).unwrap_or(u32::MAX)
    }
  }

  /// The DM every check this crew makes carries, with its reasons: crew
  /// lost to criticals (High Guard p. 27) and radiation (p. 31). Zero
  /// entries are kept so a log can name both terms.
  #[must_use]
  pub fn crew_dm_terms(&self) -> [(&'static str, i16); 2] {
    [
      (
        "crew losses",
        crate::rules_tables::crew_loss_dm(self.current_crew, self.design.crew),
      ),
      (
        "radiation",
        crate::rules_tables::radiation_dm(
          self.design.hull,
          self.radiation_hull_lost,
          self.meson_hull_lost,
          self.design.radiation_shielding,
        ),
      ),
    ]
  }

  /// The DM every check this crew makes carries: the sum of
  /// [`crew_dm_terms`](Self::crew_dm_terms).
  #[must_use]
  pub fn crew_dm(&self) -> i16 {
    self.crew_dm_terms().iter().map(|(_, dm)| dm).sum()
  }

  /// Hull lost to a Radiation weapon: `damage` of it, from a meson or not,
  /// which decides whether shielding counts (High Guard p. 31).
  pub fn take_radiation(&mut self, damage: u32, meson: bool) {
    if meson {
      self.meson_hull_lost = self.meson_hull_lost.saturating_add(damage);
    } else {
      self.radiation_hull_lost = self.radiation_hull_lost.saturating_add(damage);
    }
  }

  /// Records an attack on this ship that got as far as its roll, which puts
  /// her under fire.
  ///
  /// # Arguments
  /// * `attacker` - The ship that attacked.
  pub fn note_attack(&mut self, attacker: &str) {
    self.under_fire = true;
    self.taken.entry(attacker.to_string()).or_default().attacks += 1;
  }

  /// A hit by `attacker`: the hull it took, and the criticals it caused.
  pub fn note_hit(&mut self, attacker: &str, hull: u32, criticals: u32) {
    let taken = self.taken.entry(attacker.to_string()).or_default();
    taken.hits += 1;
    taken.hull = taken.hull.saturating_add(hull);
    taken.criticals = taken.criticals.saturating_add(criticals);
  }

  /// The tally of one attacker's missiles at this ship, added when there is
  /// none yet. Missiles launched at her put her under fire.
  ///
  /// # Arguments
  /// * `attacker` - The ship that launched them.
  /// * `kind` - Missiles or torpedoes.
  /// * `warhead` - Their type.
  /// * `rounds_ago` - Rounds since they were launched.
  ///
  /// # Returns
  /// The tally, to be counted up.
  pub fn missile_tally(
    &mut self, attacker: &str, kind: WeaponType, warhead: Warhead, rounds_ago: u32,
  ) -> &mut MissileTally {
    self.under_fire = true;
    let tallies = &mut self.taken.entry(attacker.to_string()).or_default().missiles;
    let index = tallies
      .iter()
      .position(|tally| tally.kind == kind && tally.warhead == warhead && tally.rounds_ago == rounds_ago)
      .unwrap_or_else(|| {
        tallies.push(MissileTally {
          kind,
          warhead,
          rounds_ago,
          launched: 0,
          jammed: 0,
          hits: 0,
        });
        tallies.len() - 1
      });
    &mut tallies[index]
  }

  /// `count` of `attacker`'s missiles stopped by this ship's point defence.
  pub fn note_intercepted(&mut self, attacker: &str, count: u32) {
    self.taken.entry(attacker.to_string()).or_default().intercepted += count;
  }

  /// Revive up to `count` of the frozen watch, who replace crew lost to
  /// criticals (High Guard p. 27). Returns how many came out of the berths:
  /// no more than are in them, and no more than the complement is short.
  pub fn revive_watch(&mut self, count: u32) -> u32 {
    let short = self.design.crew.saturating_sub(self.current_crew);
    let revived = count.min(self.frozen_watch).min(short);
    self.frozen_watch -= revived;
    self.current_crew += revived;
    revived
  }

  /// Turn sensor hand-off on or off.
  ///
  /// Switching it on also switches transmitting on, because sharing contacts
  /// means broadcasting them. Switching it off leaves transmitting where it is:
  /// the crew may have wanted to be lit up anyway, and silently going quiet
  /// would be a surprise.
  pub fn set_handoff_sensors(&mut self, handoff: bool) {
    self.handoff_sensors = handoff;
    if handoff {
      self.transmitting = true;
    }
  }

  /// Whether this ship knows where `target` is.
  ///
  /// Ships on the same side always do. A squadron shares a plot as a matter of
  /// course — they launched together, they are in comms, and they are not
  /// hunting each other — so making a sensop roll to find your own wingman
  /// would be strange. This is not a sensor hand-off: hand-offs share contacts
  /// on *third parties*, and cost Bandwidth and an emission to do it.
  ///
  /// Otherwise it is a question of what the sensors have found.
  #[must_use]
  pub fn detects(&self, target: &Ship) -> bool {
    if let (Some(mine), Some(theirs)) = (self.team, target.team) {
      if mine == theirs {
        return true;
      }
    }
    self.contacts.iter().any(|name| name == target.get_name())
  }

  /// Set the ship's emissions, returning whether shutting down active sensors
  /// dropped any locks.
  ///
  /// `None` leaves a setting alone, so a caller can change one without knowing
  /// the other.
  ///
  /// A ship still dark when the round runs loses every sensor lock it holds
  /// (`Entities::drop_locks_of_dark_ships`). A lock is deliberate, continuous
  /// illumination of a target - the Stealthed Ships table charges DM+2 for
  /// "sensor locks, electronic warfare or other deliberate use of active
  /// sensors" - so it cannot survive going quiet. Contacts are kept: High Guard
  /// p. 77 has detection "maintained under most circumstances" once
  /// established, and it is that asymmetry that makes going dark a real choice
  /// rather than a free one. House rule; RAW does not say.
  ///
  /// The locks go when the round runs, not here: turning the sensors off and
  /// back on again before then costs nothing.
  ///
  /// Returns whether this went dark with locks held, which will drop unless
  /// the sensors are back on by the end of the round.
  pub fn set_emissions(&mut self, active_sensors: Option<bool>, transmitting: Option<bool>) -> bool {
    if let Some(transmitting) = transmitting {
      // Sharing a sensor picture means transmitting one. The client greys the
      // control out while hand-off is on, but the rule is enforced here so a
      // hand-crafted request cannot produce a ship sharing contacts in silence.
      self.transmitting = transmitting || self.handoff_sensors;
    }

    let Some(active_sensors) = active_sensors else {
      return false;
    };

    let going_dark = self.active_sensors && !active_sensors;
    self.active_sensors = active_sensors;
    going_dark && !self.sensor_locks.is_empty()
  }

  /// Set possible pilot actions for the next round. These include allocating thrust to dodging as
  /// well as allocating a single point of thrust to assist gunners.
  ///
  /// # Errors
  /// Returns 'Err' if there isn't enough thrust to perform these actions.
  pub fn set_pilot_actions(&mut self, thrust: Option<u8>, assist: Option<bool>) -> Result<(), InvalidThrustError> {
    let old_agility = self.dodge_thrust;
    let old_assist = self.assist_gunners;

    self.dodge_thrust = 0;
    self.assist_gunners = false;

    // First see if we can set the dodge thrust
    match thrust {
      Some(thrust) if thrust > self.max_acceleration() => {
        let old_max_acceleration = self.max_acceleration();
        warn!(
          "(Ship.set_agility_thrust) {}: thrust {} exceeds max acceleration {}",
          self.name, thrust, old_max_acceleration
        );
        // Back to the old order, but never to more than the drive can now
        // give: a refusal must not leave a dodge she cannot power.
        self.dodge_thrust = old_agility;
        self.assist_gunners = old_assist;
        self.fit_pilot_reserve();
        Err(InvalidThrustError(format!(
          "Thrust {thrust} exceeds max acceleration {old_max_acceleration}."
        )))
      }
      _ => {
        if let Some(thrust) = thrust {
          self.dodge_thrust = thrust;
        }

        // Second see if we can accommodate assist gunner
        if let Some(assist) = assist {
          if assist && self.max_acceleration() < 1 {
            warn!(
              "(Ship.set_agility_thrust) {}: no thrust available to reserve for assisting gunners (dodge {thrust:?}).",
              self.name
            );
            self.dodge_thrust = old_agility;
            self.fit_pilot_reserve();
            Err(InvalidThrustError(
              "No thrust available to reserve for assisting gunners".to_string(),
            ))
          } else {
            self.assist_gunners = assist;
            Ok(())
          }
        } else {
          self.assist_gunners = false;
          Ok(())
        }
      }
    }
  }

  /// Cut the pilot's dodge and gunner assist down to the drive she has left.
  ///
  /// A standing dodge is thrust held back from the drive. A critical, a power
  /// shortfall or an overload running out can take that thrust away, and the
  /// game used to keep the old dodge anyway: a ship with a dead drive still
  /// made every attacker pay for a dodge. The dodge is kept before the
  /// assist, as when they are ordered. Returns whether anything was cut.
  pub fn fit_pilot_reserve(&mut self) -> bool {
    let drive =
      u8::min(self.design.thrust_from_power(self.power_for_drive()), self.current_maneuver) + self.temporary_maneuver;
    let dodge = self.dodge_thrust.min(drive);
    let assist = self.assist_gunners && dodge < drive;
    let cut = dodge != self.dodge_thrust || assist != self.assist_gunners;
    if cut {
      info!(
        "(Ship.fit_pilot_reserve) {}: drive down to {drive}, so dodge {} -> {dodge} and assist {} -> {assist}.",
        self.name, self.dodge_thrust, self.assist_gunners
      );
      self.dodge_thrust = dodge;
      self.assist_gunners = assist;
    }
    cut
  }

  /// Spend one point of the pilot's dodge on an attack.
  pub fn decrement_dodge_thrust(&mut self) {
    if self.get_dodge_thrust() == 0 {
      warn!(
        "(Ship.decrement_dodge_thrust) {}: attempting to decrement a 0 dodge thrust; should never happen.",
        self.name
      );
    }
    self.dodge_spent = self.dodge_spent.saturating_add(1);
  }

  /// Assisting the gunners takes a pilot at their station.
  #[must_use]
  pub fn get_assist_gunners(&self) -> bool {
    self.assist_gunners && self.station_working(BridgeStation::Pilot)
  }
  pub fn reset_pilot_actions(&mut self) {
    self.dodge_thrust = 0;
    self.dodge_spent = 0;
    self.assist_gunners = false;
  }

  /// One power line for each kind of screen the ship carries, not yet named.
  fn screen_lines(&self) -> impl Iterator<Item = PowerLine> + '_ {
    ScreenType::iter().filter_map(|kind| {
      let draw = self.design.screen_power(kind);
      (draw > 0).then(|| PowerLine {
        system: PowerSystem::Screens(kind),
        label: String::new(),
        draw,
        received: 0,
        online: self.is_online(PowerSystem::Screens(kind)),
        on_demand: false,
      })
    })
  }

  /// Every call on the power plant, in the order a console should show them,
  /// with what each one needs and what it is actually getting.
  ///
  /// High Guard pp. 16-17 and the weapon tables: basic systems are 20% of the
  /// hull, the drives 10% of the hull per point of Thrust or jump number,
  /// sensors by grade, and each weapon mount what its guns draw.
  ///
  /// A plant that cannot meet all of it feeds systems in this order: life
  /// support, sensors, weapons, screens, launch tubes and recovery decks,
  /// other ship features, then the manoeuvre drive. The drive is last because
  /// it alone can use a partial share: everything else either runs or does
  /// not. The jump drive draws only as the ship jumps, from what is spare.
  #[must_use]
  pub fn power_lines(&self) -> Vec<PowerLine> {
    let mut lines = self.unnamed_power_lines();
    for line in &mut lines {
      line.label = self.power_label(line.system);
    }
    lines
  }

  /// What a console calls one of the calls on the power plant.
  ///
  /// # Arguments
  /// * `system` - The system that draws the power.
  ///
  /// # Returns
  /// Its name, or an empty one for a weapon or feature the ship doesn't have.
  fn power_label(&self, system: PowerSystem) -> String {
    match system {
      PowerSystem::Basic if self.basic_power_halved => "Basic systems (half)".to_string(),
      PowerSystem::Basic => "Basic systems".to_string(),
      PowerSystem::Sensors => format!("Sensors ({})", String::from(self.current_sensors)),
      PowerSystem::Weapon(index) => self.weapons().get(index).map_or_default(String::from),
      PowerSystem::Screens(kind) => format!(
        "{} x{}",
        kind.plural(),
        self.design.screens.iter().filter(|screen| **screen == kind).count()
      ),
      PowerSystem::Feature(index) => self.design.features.get(index).map_or_default(|feature| feature.name.clone()),
      PowerSystem::Maneuver => format!("M-drive (thrust {})", self.design.maneuver),
      PowerSystem::Jump => format!("J-drive (jump {})", self.design.jump),
    }
  }

  /// [`Ship::power_lines`] with every label left empty. Combat asks what is
  /// powered for every shot, and has no use for the names.
  ///
  /// # Returns
  /// The lines, in the same order.
  fn unnamed_power_lines(&self) -> Vec<PowerLine> {
    let hull = self.design.displacement;
    let basic = self.design.basic_power();
    let mut lines = vec![
      PowerLine {
        system: PowerSystem::Basic,
        label: String::new(),
        draw: if self.basic_power_halved { basic / 2 } else { basic },
        received: 0,
        // The one thing that cannot be switched off, only turned down.
        online: true,
        on_demand: false,
      },
      PowerLine {
        system: PowerSystem::Sensors,
        label: String::new(),
        draw: sensor_power(self.current_sensors),
        received: 0,
        online: self.is_online(PowerSystem::Sensors),
        on_demand: false,
      },
    ];
    for (index, weapon) in self.weapons().iter().enumerate() {
      // A battery draws for the mounts it has left, not the ones it lost.
      let draw = weapon_mount_power(weapon) / u32::from(weapon.mounts()) * u32::from(self.live_mounts(index).max(1));
      // A weapon on a Firmpoint draws "25% (rounding up)" less (High Guard
      // p. 26), which a small craft's design counts on.
      let draw = if on_firmpoints(self.design.displacement) {
        (draw * 3).div_ceil(4)
      } else {
        draw
      };
      if draw == 0 {
        continue;
      }
      lines.push(PowerLine {
        system: PowerSystem::Weapon(index),
        label: String::new(),
        draw,
        received: 0,
        // A ship fresh off the wire has no switch list yet: her guns are on.
        online: self.is_online(PowerSystem::Weapon(index)) && self.active_weapons.get(index).copied().unwrap_or(true),
        on_demand: false,
      });
    }
    // Screens run with the guns (High Guard p. 41).
    lines.extend(self.screen_lines());
    let feature_line = |index: usize, feature: &ShipFeature| PowerLine {
      system: PowerSystem::Feature(index),
      label: String::new(),
      draw: feature.power,
      received: 0,
      online: self.is_online(PowerSystem::Feature(index)),
      on_demand: false,
    };
    let is_flight = |feature: &ShipFeature| {
      matches!(
        feature.kind,
        Some(FeatureKind::LaunchTube { .. } | FeatureKind::RecoveryDeck { .. })
      )
    };
    // A fitting with no draw is not a line on the power board.
    let powered = |flight: bool| {
      self
        .design
        .features
        .iter()
        .enumerate()
        .filter(move |(_, feature)| feature.power > 0 && is_flight(feature) == flight)
    };
    // Launch tubes and recovery decks are operational kit, like the weapons,
    // so they are fed before the other features.
    lines.extend(powered(true).map(|(index, feature)| feature_line(index, feature)));
    lines.extend(powered(false).map(|(index, feature)| feature_line(index, feature)));
    // The drive comes last because it alone can use a partial share.
    lines.push(PowerLine {
      system: PowerSystem::Maneuver,
      label: String::new(),
      draw: self.design.drive_power(self.design.maneuver),
      received: 0,
      online: self.is_online(PowerSystem::Maneuver),
      on_demand: false,
    });
    if self.design.jump > 0 {
      lines.push(PowerLine {
        system: PowerSystem::Jump,
        label: String::new(),
        draw: hull / 10 * u32::from(self.design.jump),
        received: 0,
        online: self.is_online(PowerSystem::Jump),
        // "This Power requirement is only needed when the ship actually
        // initiates a jump" (High Guard p. 16).
        on_demand: true,
      });
    }

    // Hand out what the plant makes, in order. A system that cannot have its
    // full draw gets nothing and the next one is still tried: a plant with 20
    // to spare can run the sensors even when it cannot run the drive.
    let mut remaining = self.available_power();
    for line in &mut lines {
      if !line.online || line.on_demand {
        continue;
      }
      if line.system == PowerSystem::Maneuver {
        // The drive takes what is left and flies at whatever that buys.
        line.received = remaining.min(line.draw);
      } else if remaining >= line.draw {
        line.received = line.draw;
      }
      remaining -= line.received;
    }
    lines
  }

  /// One system's line, for asking whether it is running.
  #[must_use]
  pub fn power_line(&self, system: PowerSystem) -> Option<PowerLine> {
    self.power_lines().into_iter().find(|line| line.system == system)
  }

  /// Whether a system is switched on and fed.
  ///
  /// A system with no line draws nothing -- a missile rack is a rack, and a
  /// Basic sensor suite is a pair of eyes -- so there is nothing to feed and
  /// nothing that can starve it.
  #[must_use]
  pub fn is_powered(&self, system: PowerSystem) -> bool {
    self
      .unnamed_power_lines()
      .iter()
      .find(|line| line.system == system)
      .is_none_or(PowerLine::powered)
  }

  /// The systems that are switched off, whether or not the plant could feed
  /// them.
  ///
  /// # Returns
  /// The systems, in the order they were switched off.
  #[must_use]
  pub fn offline(&self) -> &[PowerSystem] {
    self.offline.as_deref().unwrap_or_default()
  }

  /// Whether the engineer has left this system running.
  #[must_use]
  pub fn is_online(&self, system: PowerSystem) -> bool {
    !self.offline().contains(&system)
  }

  /// Finds the ship's holographic hull.
  ///
  /// # Returns
  /// The fitting and its place in the design's list of features, or `None` if
  /// she hasn't one.
  #[must_use]
  pub fn hologram(&self) -> Option<(usize, &ShipFeature)> {
    self
      .design
      .features
      .iter()
      .enumerate()
      .find(|(_, feature)| feature.kind == Some(FeatureKind::HolographicHull))
  }

  /// Whether the ship's holographic hull is running: fitted, switched on and
  /// fed.
  ///
  /// # Returns
  /// `true` if it is.
  #[must_use]
  pub fn hologram_running(&self) -> bool {
    self
      .hologram()
      .is_some_and(|(index, _)| self.is_powered(PowerSystem::Feature(index)))
  }

  /// The ship she looks like to everyone outside her side.
  ///
  /// # Returns
  /// Her disguise, or `None` if her crew hasn't picked one or the hologram
  /// isn't running.
  #[must_use]
  pub fn disguise_showing(&self) -> Option<&Disguise> {
    self.disguise.as_ref().filter(|_| self.hologram_running())
  }

  /// The stealth coating that is working. House rule: a hologram lights up the
  /// hull, so the coating does nothing while one is running.
  ///
  /// # Returns
  /// The coating's grade, or `None` if she has none or it is not working.
  #[must_use]
  pub fn stealth(&self) -> Option<Stealth> {
    self.design.stealth.filter(|_| !self.hologram_running())
  }

  /// Makes the ship that a hologram shows in place of this one: an ordinary
  /// ship of the design, with only what others can see of this ship. Anything
  /// not listed here stays that of the design, so that a new field of [`Ship`]
  /// doesn't give a disguise away.
  ///
  /// # Arguments
  /// * `design` - The class she looks like.
  ///
  /// # Returns
  /// The ship to show, still under this one's name.
  pub(crate) fn seen_as(&self, design: &Arc<ShipDesignTemplate>) -> Ship {
    let mut seen = Ship::new(self.name.clone(), self.position, self.velocity, design, None, None);
    seen.plan = self.plan.clone();
    seen.current_hull = same_share(self.current_hull, self.design.hull, design.hull);
    seen.crit_level = self.crit_level;
    seen.sensor_locks.clone_from(&self.sensor_locks);
    seen.contacts.clone_from(&self.contacts);
    seen.active_sensors = self.active_sensors;
    seen.transmitting = self.transmitting;
    seen.handoff_sensors = self.handoff_sensors;
    seen.team = self.team;
    seen.squadron.clone_from(&self.squadron);
    seen.held_still = self.held_still;
    seen.landed.clone_from(&self.landed);
    seen.controller = self.controller;
    // What her side is trying to do decides who has won, on every screen.
    seen.goal = self.goal;
    seen.post.clone_from(&self.post);
    seen.post_radius = self.post_radius;
    seen.pinned = self.pinned;
    seen
  }

  /// Power everything running asks for, leaving out the jump drive, which
  /// only draws as the ship jumps.
  #[must_use]
  pub fn power_demand(&self) -> u32 {
    self
      .unnamed_power_lines()
      .iter()
      .filter(|line| line.online && !line.on_demand)
      .map(|line| line.draw)
      .sum()
  }

  /// The computer's Processing score, which is what Bandwidth is measured
  /// against.
  ///
  /// Takes the ship's current figure, so a computer hit knocks capacity out
  /// and the software it was running has to be shed.
  #[must_use]
  pub fn processing(&self) -> u32 {
    self.current_computer.saturating_sub(self.ion_bandwidth_loss)
  }

  /// What a package costs this ship to run.
  ///
  /// A /bis computer's Processing "is increased by +5 for the purposes of
  /// running Jump Control programs only" (Core Rulebook p. 180), which comes
  /// to the same thing as Jump Control costing five less: the Type-S scout's
  /// Computer/5bis runs Jump Control/2 for nothing, and the five points it
  /// would have cost are not taken from anything else either.
  ///
  /// A Virtual Gunner "can replace any number of gunners, although it requires
  /// +1 Bandwidth for every 10 gunners or part of beyond the first 10" (High
  /// Guard p. 76), and on a military ship one virtual gunner replaces the crew
  /// of "a turret, barbette, bay or screen". So it costs its listed Bandwidth
  /// plus a point for every ten of the positions it is filling past ten.
  #[must_use]
  pub fn bandwidth_cost(&self, package: Software) -> u32 {
    match package.kind {
      SoftwareKind::JumpControl if self.design.computer_bis => package.bandwidth().saturating_sub(5),
      SoftwareKind::VirtualGunner => {
        package.bandwidth() + self.virtual_gunner_positions().saturating_sub(10).div_ceil(10)
      }
      _ => package.bandwidth(),
    }
  }

  /// The positions a Virtual Gunner would fill: every mount and screen with
  /// nobody at it. A point defence battery needs no gunner, so it is not one.
  #[must_use]
  pub fn virtual_gunner_positions(&self) -> u32 {
    let crew = self.get_crew();
    let mounts = self
      .weapons()
      .iter()
      .enumerate()
      .filter(|(index, weapon)| !matches!(weapon.mount, WeaponMount::Battery(_)) && !crew.has_gunner(*index))
      .count();
    let screens = (0..self.design.screens.len())
      .filter(|index| !crew.has_screen_gunner(*index))
      .count();
    u32::try_from(mounts + screens).unwrap_or(u32::MAX)
  }

  /// What is actually running: the crew's list, less anything the computer
  /// can no longer carry.
  ///
  /// `software_running` is what the crew asked for and survives damage, so a
  /// bridge hit that halves Bandwidth puts programs out without forgetting
  /// them, and repairing the computer brings back what fits again. Ordered
  /// as the crew set it, free software first since it costs nothing.
  #[must_use]
  pub fn effective_software(&self) -> Vec<Software> {
    if !self.station_working(BridgeStation::Computer) {
      return vec![];
    }
    let mut used = 0;
    let mut running = Vec::new();
    for package in self
      .software_running
      .iter()
      .filter(|package| package.always_running())
      .chain(self.software_running.iter().filter(|package| !package.always_running()))
    {
      let cost = self.bandwidth_cost(*package);
      if used + cost <= self.processing() {
        used += cost;
        running.push(*package);
      }
    }
    running
  }

  /// Bandwidth the running software is using, as this ship pays for it.
  #[must_use]
  pub fn bandwidth_used(&self) -> u32 {
    self
      .effective_software()
      .iter()
      .map(|package| self.bandwidth_cost(*package))
      .sum()
  }

  /// Whether a package is installed aboard.
  #[must_use]
  pub fn has_software(&self, kind: SoftwareKind) -> bool {
    self.software.iter().any(|package| package.kind == kind)
  }

  /// The level of a package that is currently running, if one is.
  ///
  /// This is the question every effect asks: not "does the ship own Evade"
  /// but "is Evade running right now, and at what level".
  #[must_use]
  pub fn running_level(&self, kind: SoftwareKind) -> Option<u8> {
    // Software runs on the computer, so a computer that has rebooted or been
    // destroyed takes every program with it (Core Rulebook p. 170: "computer
    // reboots, all software unavailable this round and next", and "computer
    // destroyed"). The station carries both states: disabled for the reboot,
    // destroyed until someone repairs it.
    self
      .effective_software()
      .iter()
      .filter(|package| package.kind == kind)
      .map(|package| package.level)
      .max()
  }

  /// The DM Auto-Repair lends a repair attempt.
  ///
  /// The program "can give a positive DM to a repair attempt equal to the
  /// listed number" and "requires the ship to carry repair drones" (Core
  /// Rulebook p. 161), which is what the drones are for: they are the hands
  /// the program works with.
  #[must_use]
  pub fn auto_repair_mod(&self) -> u8 {
    if self.has_feature(FeatureKind::RepairDrones) {
      self.running_level(SoftwareKind::AutoRepair).unwrap_or(0)
    } else {
      0
    }
  }

  /// Whether the hull is fitted with this.
  #[must_use]
  pub fn has_feature(&self, kind: FeatureKind) -> bool {
    self.design.features.iter().any(|feature| feature.kind == Some(kind))
  }

  /// Bandwidth left over, which is what a sensor hand-off needs a point of.
  ///
  /// "A hand-off requires one point of available computer Bandwidth from both
  /// the host and recipient ship", and a host can serve as many ships as it
  /// has points spare (High Guard p. 78). Computer cores -- the Processing 40
  /// and up machines capital ships carry -- "multiply available Bandwidth
  /// points by 10 for this purpose", which is how a carrier feeds a squadron.
  #[must_use]
  pub fn bandwidth_spare(&self) -> u32 {
    if !self.station_working(BridgeStation::Computer) {
      return 0;
    }
    let spare = self.processing().saturating_sub(self.bandwidth_used());
    if self.processing() >= COMPUTER_CORE_PROCESSING {
      spare.saturating_mul(10)
    } else {
      spare
    }
  }

  /// Whether this package could run on top of what is already running.
  #[must_use]
  pub fn can_run(&self, package: Software) -> bool {
    if self.software_running.contains(&package) {
      return true;
    }
    self.bandwidth_used() + self.bandwidth_cost(package) <= self.processing()
  }

  /// Start or stop a package. Returns whether the ship obeyed.
  ///
  /// Free software is always running and cannot be stopped; anything that
  /// would overrun the computer is refused.
  pub fn set_software_running(&mut self, package: Software, running: bool) -> bool {
    if !self.has_software(package.kind) {
      return false;
    }
    if package.always_running() {
      // Nothing to free, and nothing sensible to do with the request.
      return running;
    }
    if running {
      if !self.can_run(package) {
        return false;
      }
      if !self.software_running.contains(&package) {
        // One level of a package at a time: starting Evade/2 replaces Evade/1.
        self.software_running.retain(|running| running.kind != package.kind);
        self.software_running.push(package);
      }
    } else {
      self.software_running.retain(|running| *running != package);
    }
    true
  }

  /// Fuel one jump number costs: a tenth of the ship's tonnage, so a jump-2
  /// costs a fifth of the hull (High Guard p. 11).
  ///
  /// Tonnage, not hull points. A Scout/Courier is 100 tons with 40 hull
  /// points, and its jump-2 costs 20 tons of fuel, not 4.
  #[must_use]
  pub fn fuel_per_jump_number(&self) -> u32 {
    self.design.displacement / 10
  }

  /// What a full jump costs this ship at its current drive rating.
  #[cfg(test)]
  #[must_use]
  pub fn fuel_for_full_jump(&self) -> u32 {
    self.fuel_per_jump_number() * u32::from(self.current_jump)
  }

  /// The furthest this ship can actually jump: what the drive is rated for,
  /// or what is in the tanks, whichever runs out first.
  #[must_use]
  pub fn jump_range_available(&self) -> u8 {
    let per = self.fuel_per_jump_number();
    if per == 0 {
      return 0;
    }
    let affordable = u8::try_from(self.current_fuel / per).unwrap_or(u8::MAX);
    // Jump Control is what plots the jump: "allows jumps of up to the
    // specified number. Incorporates astrogation software and jump engine
    // management" (CRB p. 161). Without it running there is no jump at all,
    // whatever the drive is rated for or the tanks hold.
    let plotted = self.running_level(SoftwareKind::JumpControl).unwrap_or(0);
    affordable.min(self.current_jump).min(plotted)
  }

  /// Whether the sensors are running. A suite with no power finds nothing and
  /// locks onto nothing.
  #[must_use]
  pub fn sensors_powered(&self) -> bool {
    self.is_powered(PowerSystem::Sensors)
  }

  /// Whether this mount has the power to fire.
  #[must_use]
  pub fn weapon_powered(&self, index: usize) -> bool {
    self.is_powered(PowerSystem::Weapon(index))
  }

  /// Finds the mounts that can fire or defend this round: not lost to a
  /// critical, and with Power. Works the budget out once for all of them.
  ///
  /// # Returns
  /// Whether each mount works, by weapon index.
  #[must_use]
  pub fn working_mounts(&self) -> Vec<bool> {
    let mut working = self.active_weapons.clone();
    for line in self.unnamed_power_lines() {
      if let PowerSystem::Weapon(index) = line.system {
        if let Some(mount) = working.get_mut(index) {
          *mount &= line.powered();
        }
      }
    }
    working
  }

  /// Whether the jump drive is switched on and the plant could find its draw
  /// on top of everything else running.
  #[must_use]
  pub fn jump_powered(&self) -> bool {
    let Some(jump) = self.power_line(PowerSystem::Jump) else {
      return false;
    };
    let running: u32 = self
      .power_lines()
      .iter()
      .filter(|line| !line.on_demand)
      .map(|line| line.received)
      .sum();
    jump.online && self.available_power().saturating_sub(running) >= jump.draw
  }

  /// Power left over, or `None` when the ship is drawing more than it makes.
  #[must_use]
  pub fn power_spare(&self) -> Option<u32> {
    self.available_power().checked_sub(self.power_demand())
  }

  /// Switch a system off, or back on. Basic systems cannot be switched off --
  /// use [`Ship::set_basic_power_halved`] to turn them down instead.
  pub fn set_online(&mut self, system: PowerSystem, online: bool) {
    if system == PowerSystem::Basic {
      return;
    }
    let offline = self.offline.get_or_insert_default();
    offline.retain(|off| *off != system);
    if !online {
      offline.push(system);
    }
  }

  /// Run basic ship systems at half power, or back at full.
  pub fn set_basic_power_halved(&mut self, halved: bool) {
    self.basic_power_halved = halved;
  }

  /// Thrust left for evasion this round: what the pilot set aside, less what
  /// has already been dodged. None without a pilot at their station.
  #[must_use]
  pub fn get_dodge_thrust(&self) -> u8 {
    // A pinned ship expends no Thrust, and a dodge is Thrust (HG p. 61).
    if self.station_working(BridgeStation::Pilot) && !self.pinned {
      self.dodge_thrust.saturating_sub(self.dodge_spent)
    } else {
      0
    }
  }

  pub fn set_point_defense_list(&mut self, list: Vec<(usize, u16)>) {
    self.point_defense_list = list;
  }

  pub fn add_point_defense_pool(&mut self, pool: u32) {
    self.point_defense_pool += pool;
  }

  pub fn set_point_defense_pool(&mut self, pool: u32) {
    self.point_defense_pool = pool;
  }

  pub fn set_repulsor_pool(&mut self, pool: u32) {
    self.repulsor_pool = pool;
  }

  /// Stop one incoming missile or torpedo, if the round's defences can.
  ///
  /// Repulsor points go to torpedoes first, where each one is worth two
  /// point-defence points, and to missiles only once point defence is spent.
  /// A partial pool stops nothing: one point-defence point left will not
  /// half-destroy a torpedo, and that point stays available for a missile.
  ///
  /// # Arguments
  /// * `kind` - Missile or torpedo.
  /// * `warhead` - Its type. Point defence has DM-2 against a bomb-pumped
  ///   torpedo (High Guard p. 41), so part of the pool is no use against one.
  ///
  /// # Returns
  /// Whether it was stopped.
  pub fn take_interception(&mut self, kind: WeaponType, warhead: Warhead) -> bool {
    let torpedo = kind == WeaponType::Torpedo;
    if torpedo && self.repulsor_pool > 0 {
      self.repulsor_pool -= 1;
      return true;
    }
    let cost = crate::combat::interception_cost(kind);
    let no_use = if warhead == Warhead::BombPumped {
      self.bomb_pumped_penalty
    } else {
      0
    };
    if self.point_defense_pool >= cost.saturating_add(no_use) {
      self.point_defense_pool -= cost;
      // Anything else is stopped first with what is no use against a
      // bomb-pumped torpedo, so the order they arrive in doesn't matter.
      if warhead != Warhead::BombPumped {
        self.bomb_pumped_penalty = self.bomb_pumped_penalty.saturating_sub(cost);
      }
      return true;
    }
    if !torpedo && self.repulsor_pool > 0 {
      self.repulsor_pool -= 1;
      return true;
    }
    false
  }

  /// Clears the round's defences: point defence, repulsors, screens and sand.
  pub fn clear_point_defense(&mut self) {
    self.point_defense_list.clear();
    self.point_defense_pool = 0;
    self.bomb_pumped_penalty = 0;
    self.repulsor_pool = 0;
    self.screen_pool.clear();
    self.damper_pool = 0;
    self.radiation_damped = false;
    self.sand_left.clear();
  }

  /// Turns nuclear dampers on a hit by a nuclear warhead, as many as it takes.
  ///
  /// The nuclear warheads that hit a ship in one round are treated as one salvo
  /// (see FAQ.md). Dampers are turned on it one at a time until they cover the
  /// damage or there are none left, and what a hit doesn't need goes to the
  /// next. A damper already angled at a fusion gun this round is spent.
  ///
  /// # Arguments
  /// * `damage` - The hit's damage, after armour.
  ///
  /// # Returns
  /// What the dampers take off the hit. Once one of them has worked, no nuclear
  /// warhead does radiation damage for the rest of the round.
  pub fn damp_nuclear(&mut self, damage: u32) -> Screening {
    let mut screens = 0;
    for (screen, pool) in self.design.screens.iter().zip(self.screen_pool.iter_mut()) {
      if *screen != ScreenType::NuclearDamper || self.damper_pool >= damage {
        continue;
      }
      let Some(reduction) = pool.take() else {
        continue;
      };
      screens += 1;
      self.damper_pool = self.damper_pool.saturating_add(reduction);
      self.radiation_damped |= reduction > 0;
    }
    let reduction = self.damper_pool.min(damage);
    self.damper_pool -= reduction;
    Screening {
      reduction,
      screens,
      stops_radiation: self.radiation_damped,
    }
  }

  pub fn set_screen_pool(&mut self, pool: Vec<Option<u32>>) {
    self.screen_pool = pool;
  }

  /// Whether any screen not yet angled this round defends against `kind`.
  #[must_use]
  pub fn has_screens_for(&self, kind: WeaponType) -> bool {
    self
      .design
      .screens
      .iter()
      .zip(&self.screen_pool)
      .any(|(screen, pool)| pool.is_some() && screen.defends_against(kind))
  }

  /// Angle this round's unangled screens at `hits`, each hit a weapon and its
  /// damage after armour and the Damage Multiple, and say what each hit loses.
  ///
  /// "A gunner may only angle screens against one attack per round" (High
  /// Guard 2022 FAQ, p. 2), and every screen has its own gunner, so each
  /// screen goes on exactly one hit and its whole reduction applies to that
  /// hit alone; what the hit did not need is lost.  Screens are taken in
  /// order, and each goes on the largest hit it defends against that no
  /// screen is on yet; once every such hit has one, on whichever has the most
  /// damage left.  So several screens can be on one hit, each its own
  /// gunner's one attack.  A screen whose check failed is angled all the
  /// same and takes nothing off.  A screen with nothing it defends against
  /// stays unangled, for a later attack this round.
  pub fn angle_screens(&mut self, hits: &[(WeaponType, u32)]) -> Vec<Screening> {
    let mut screenings = vec![Screening::default(); hits.len()];
    for (screen, pool) in self.design.screens.iter().zip(self.screen_pool.iter_mut()) {
      let Some(reduction) = *pool else {
        continue;
      };
      let target = hits
        .iter()
        .zip(&screenings)
        .enumerate()
        .filter(|(_, ((kind, damage), screening))| screen.defends_against(*kind) && *damage > screening.reduction)
        .max_by_key(|(index, ((_, damage), screening))| {
          // The earlier hit wins a tie, so the order is the resolution order.
          (screening.screens == 0, damage - screening.reduction, std::cmp::Reverse(*index))
        })
        .map(|(index, _)| index);
      let Some(target) = target else {
        continue;
      };
      screenings[target].reduction += reduction;
      screenings[target].screens += 1;
      *pool = None;
    }
    screenings
  }

  // Engineer action getters and setters
  #[cfg(test)]
  #[must_use]
  pub fn get_temporary_maneuver(&self) -> u8 {
    self.temporary_maneuver
  }

  /// Grant the drive's overload for `rounds` rounds, starting with the next.
  pub fn set_temporary_maneuver(&mut self, value: u8, rounds: u8) {
    self.temporary_maneuver = value;
    self.temporary_maneuver_rounds = rounds;
  }

  /// Rounds of drive overload left, including the one being played.
  #[must_use]
  pub fn temporary_maneuver_rounds(&self) -> u8 {
    self.temporary_maneuver_rounds
  }

  /// Rounds of plant overload left.
  #[must_use]
  pub fn temporary_power_rounds(&self) -> u8 {
    self.temporary_power_rounds
  }

  /// Grant the plant's overload for `rounds` rounds, starting with the next.
  pub fn set_temporary_power_multiplier(&mut self, value: f32, rounds: u8) {
    self.temporary_power_multiplier = value;
    self.temporary_power_rounds = rounds;
  }

  #[must_use]
  pub fn get_last_repair_component(&self) -> Option<ShipSystem> {
    self.last_repair_component
  }

  pub fn set_last_repair_component(&mut self, value: Option<ShipSystem>) {
    self.last_repair_component = value;
  }

  #[must_use]
  pub fn get_repair_bonus(&self) -> u8 {
    self.repair_bonus
  }

  pub fn set_repair_bonus(&mut self, value: u8) {
    self.repair_bonus = value;
  }

  /// Resets temporary bonuses from engineer overload actions and action tracking.
  pub fn reset_temporary_bonuses(&mut self) {
    // A new round brings the pilot's spare thrust back: "each point of unspent
    // Thrust will allow the spacecraft to attempt to dodge one attack" (CRB
    // p. 171), which is a fresh allowance every round. The order itself stands
    // until the pilot changes it.
    self.dodge_spent = 0;
    // An overload runs for as many rounds as the check's Effect bought, so
    // the round ending spends one of them rather than ending it outright.
    self.temporary_maneuver_rounds = self.temporary_maneuver_rounds.saturating_sub(1);
    if self.temporary_maneuver_rounds == 0 {
      self.temporary_maneuver = 0;
    }
    self.temporary_power_rounds = self.temporary_power_rounds.saturating_sub(1);
    if self.temporary_power_rounds == 0 {
      self.temporary_power_multiplier = 1.0;
    }
    self.engineer_action_taken = false;
    self.evade_boost_used = false;
    self.leadership_points = 0;
    self.leadership_rolled = false;
  }

  #[must_use]
  pub fn get_leadership_points(&self) -> i16 {
    self.leadership_points
  }

  pub fn set_leadership_points(&mut self, value: i16) {
    self.leadership_points = value;
    self.leadership_rolled = true;
  }

  #[must_use]
  pub fn has_leadership_rolled(&self) -> bool {
    self.leadership_rolled
  }

  /// Resets repair bonus tracking when engineer switches to a different component.
  pub fn reset_repair_bonus(&mut self) {
    self.repair_bonus = 0;
    self.last_repair_component = None;
  }

  #[cfg(test)]
  #[must_use]
  pub fn has_engineer_action_taken(&self) -> bool {
    self.engineer_action_taken
  }

  pub fn set_engineer_action_taken(&mut self, value: bool) {
    self.engineer_action_taken = value;
  }

  #[must_use]
  pub fn has_evade_boost_used(&self) -> bool {
    self.evade_boost_used
  }

  pub fn set_evade_boost_used(&mut self, value: bool) {
    self.evade_boost_used = value;
  }

  /// Power actually available to run the ship, after any ion suppression.
  ///
  /// Everything that asks what the ship can currently do should read this
  /// rather than `current_power`, which is the undamaged-by-ion figure.
  #[must_use]
  pub fn available_power(&self) -> u32 {
    self.generated_power().saturating_sub(self.ion_power_loss)
  }

  /// Works out what the power plant is making this round.
  ///
  /// # Returns
  /// The Power, before any ion hit takes from it.
  #[allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
  )]
  fn generated_power(&self) -> u32 {
    // An overloaded plant makes more, and an ion hit takes from what it makes.
    //
    // The multiplier used to live in `get_effective_power`, which nothing ever
    // called -- so a successful plant overload bought its engineer nothing at
    // all: not a thrust, not a weapon, not a line on the power board. It
    // belongs here, where everything that spends Power reads it.
    (self.current_power as f32 * self.temporary_power_multiplier) as u32
  }

  /// Notes an ion hit, which suppresses Power from the next round on, and
  /// Bandwidth with it. The round it lands in is not affected.
  ///
  /// Hits stack in the rounds they share, and each lapses in its own time: a
  /// second hit neither cuts the first one short nor keeps it going.
  ///
  /// # Arguments
  /// * `amount` - The Power the hit takes.
  /// * `rounds` - How many full rounds it takes it for.
  pub fn apply_ion_damage(&mut self, amount: u32, rounds: u8) {
    if amount == 0 || rounds == 0 {
      return;
    }
    // A tenth of it spills into the computer, rounded up so that any hit at
    // all costs a point -- which is the point a sensor hand-off needs. A
    // hardened computer rides it out.
    let bandwidth = if self.design.computer_fib {
      0
    } else {
      amount.div_ceil(10)
    };
    self.ion_hits.push(IonLoss {
      power: amount,
      bandwidth,
      rounds,
    });
  }

  /// Works out the Power the ship will have in the next round, with this
  /// round's ion hits in effect and the losses that end with it gone.
  ///
  /// # Returns
  /// The Power, with the plant making what it makes now.
  #[must_use]
  pub fn power_next_round(&self) -> u32 {
    let suppressed = self
      .ion_losses
      .iter()
      .filter(|loss| loss.rounds > 1)
      .chain(&self.ion_hits)
      .fold(0_u32, |sum, loss| sum.saturating_add(loss.power));
    self.generated_power().saturating_sub(suppressed)
  }

  /// Turns the ion losses over to the next round: the ones that have run
  /// their time hand back what they took, and this round's hits take effect.
  /// Called once per round, after the last actions resolve.
  pub fn turn_over_ion_losses(&mut self) {
    for loss in &mut self.ion_losses {
      loss.rounds = loss.rounds.saturating_sub(1);
    }
    self.ion_losses.retain(|loss| loss.rounds > 0);
    // Losses that end together are kept as one, however many hits made them.
    for hit in std::mem::take(&mut self.ion_hits) {
      if let Some(loss) = self.ion_losses.iter_mut().find(|loss| loss.rounds == hit.rounds) {
        loss.power = loss.power.saturating_add(hit.power);
        loss.bandwidth = loss.bandwidth.saturating_add(hit.bandwidth);
      } else {
        self.ion_losses.push(hit);
      }
    }
    self.total_ion_losses();
  }

  /// Adds up the ion hits still running into the ship's Power loss, Bandwidth
  /// loss and rounds left.
  fn total_ion_losses(&mut self) {
    let total = |part: fn(&IonLoss) -> u32| self.ion_losses.iter().map(part).fold(0, u32::saturating_add);
    let (power, bandwidth) = (total(|loss| loss.power), total(|loss| loss.bandwidth));
    self.ion_power_loss = power;
    self.ion_bandwidth_loss = bandwidth;
    self.ion_rounds = self.ion_losses.iter().map(|loss| loss.rounds).max().unwrap_or(0);
  }
}

/// Flight operations: the berths, tubes and decks of a carrier and the craft
/// in them. See `docs/capital_ships_plan.md` §4 and the FAQ.
impl Ship {
  /// Every berth aboard -- docking spaces and full hangars -- by the tonnage
  /// it takes, one entry a berth, smallest first.
  #[must_use]
  pub fn berths(&self) -> Vec<u32> {
    let mut berths: Vec<u32> = self
      .design
      .features
      .iter()
      .filter_map(|feature| match feature.kind {
        Some(FeatureKind::DockingSpace { craft_tons, count } | FeatureKind::FullHangar { craft_tons, count }) => {
          Some(std::iter::repeat_n(craft_tons, count as usize))
        }
        _ => None,
      })
      .flatten()
      .collect();
    berths.sort_unstable();
    berths
  }

  /// Whether this ship has anywhere to put a craft.
  #[must_use]
  pub fn is_carrier(&self) -> bool {
    self.design.features.iter().any(|feature| {
      matches!(
        feature.kind,
        Some(FeatureKind::DockingSpace { .. } | FeatureKind::FullHangar { .. })
      )
    })
  }

  /// The berths nothing is in, by tonnage, smallest first, with each craft
  /// aboard in the smallest berth that takes her, largest craft first.
  #[must_use]
  pub fn berths_free(&self) -> Vec<u32> {
    let mut free = self.berths();
    let mut aboard: Vec<u32> = self.embarked.iter().map(|craft| craft.design.displacement).collect();
    aboard.sort_unstable_by(|a, b| b.cmp(a));
    for tons in aboard {
      if let Some(slot) = free.iter().position(|berth| facility_fits(*berth, tons)) {
        free.remove(slot);
      }
    }
    free
  }

  /// Whether a craft of `tons` has a free berth to come in to.
  #[must_use]
  pub fn has_berth_for(&self, tons: u32) -> bool {
    self.berths_free().iter().any(|berth| facility_fits(*berth, tons))
  }

  /// The powered facilities of one kind that take a craft of `tons`, as
  /// (how many, the largest craft they take).
  fn facilities_for(&self, tons: u32, pick: impl Fn(FeatureKind) -> Option<(u32, u32)>) -> (u32, u32) {
    self
      .design
      .features
      .iter()
      .enumerate()
      .filter(|(index, _)| self.is_powered(PowerSystem::Feature(*index)))
      .filter_map(|(_, feature)| feature.kind.and_then(&pick))
      .filter(|(craft_tons, _)| facility_fits(*craft_tons, tons))
      .fold((0, 0), |(count, largest), (craft_tons, n)| (count + n, largest.max(craft_tons)))
  }

  /// Craft of `tons` the powered launch tubes release in a round (HG FAQ:
  /// ten a tube). Zero means they go out through the berths instead.
  #[must_use]
  pub fn launch_per_round(&self, tons: u32) -> u32 {
    let (tubes, _) = self.facilities_for(tons, |kind| match kind {
      FeatureKind::LaunchTube { craft_tons, count } => Some((craft_tons, count)),
      _ => None,
    });
    tubes * CRAFT_PER_FACILITY_ROUND
  }

  /// Craft of `tons` the powered recovery decks take in a round (HG FAQ:
  /// ten a deck). Zero means they come in through the berths instead.
  #[must_use]
  pub fn recover_per_round(&self, tons: u32) -> u32 {
    let (decks, _) = self.facilities_for(tons, |kind| match kind {
      FeatureKind::RecoveryDeck { craft_tons, count } => Some((craft_tons, count)),
      _ => None,
    });
    decks * CRAFT_PER_FACILITY_ROUND
  }

  /// What the flight deck can do this round, or `None` on a ship with no
  /// berths. The rates are for the smallest craft, which is every craft a
  /// tube or deck of that size takes; `tube_tons` and `deck_tons` say how
  /// big a craft they go up to.
  #[must_use]
  pub fn flight_deck(&self) -> Option<FlightDeck> {
    if !self.is_carrier() {
      return None;
    }
    let (tubes, tube_tons) = self.facilities_for(0, |kind| match kind {
      FeatureKind::LaunchTube { craft_tons, count } => Some((craft_tons, count)),
      _ => None,
    });
    let (decks, deck_tons) = self.facilities_for(0, |kind| match kind {
      FeatureKind::RecoveryDeck { craft_tons, count } => Some((craft_tons, count)),
      _ => None,
    });
    Some(FlightDeck {
      berths: u32::try_from(self.berths().len()).unwrap_or(u32::MAX),
      berths_free: u32::try_from(self.berths_free().len()).unwrap_or(u32::MAX),
      launch_per_round: tubes * CRAFT_PER_FACILITY_ROUND,
      recover_per_round: decks * CRAFT_PER_FACILITY_ROUND,
      tube_tons,
      deck_tons,
    })
  }

  /// The craft aboard named `name`.
  #[must_use]
  pub fn craft_aboard(&self, name: &str) -> Option<&Ship> {
    self.embarked.iter().find(|craft| craft.name == name)
  }

  /// Whether `name` is in a flight operation already.
  #[must_use]
  pub fn in_flight_op(&self, name: &str) -> bool {
    self.flight_ops.iter().any(|op| op.craft == name)
  }

  /// Take `craft` aboard: into a berth, at rest relative to the carrier,
  /// with her plan, contacts and locks gone. Fresh aboard, so not yet
  /// rearmed.
  pub fn embark(&mut self, mut craft: Ship) {
    craft.rounds_aboard = 0;
    self.embarked.push(craft);
    self.stow_embarked();
  }

  /// Put the craft named `name` out of her berth: at `position` with the
  /// carrier's velocity and sensor picture, on the plot from the round's
  /// end. `None` if no such craft is aboard.
  pub fn release(&mut self, name: &str, position: Vec3) -> Option<Ship> {
    let index = self.embarked.iter().position(|craft| craft.name == name)?;
    let mut craft = self.embarked.remove(index);
    craft.position = position;
    craft.velocity = self.velocity;
    craft.plan = FlightPlan::default();
    // The air group launches with the carrier's picture: a contact she holds
    // is passed to the craft the way a hand-off would, locks are not.
    craft.contacts.clone_from(&self.contacts);
    craft.sensor_locks.clear();
    craft.held_still = false;
    craft.rounds_aboard = 0;
    craft.carrier = Some(self.name.clone());
    self.flight_ops.retain(|op| op.craft != name);
    Some(craft)
  }

  /// Refill the mounts of the craft at `index` from this ship's stores, as
  /// far as they go, each mount in order. What each mount came to, with the
  /// stores left, for the log; `None` when the craft wanted nothing or the
  /// stores had none of it.
  pub fn rearm_craft(&mut self, index: usize) -> Option<Magazine> {
    let craft = self.embarked.get_mut(index)?;
    let mut taken = Magazine::default();
    for weapon_id in 0..craft.weapons().len() {
      let (got, _) = craft.reload_from(self.magazine, weapon_id, None);
      if got.is_empty() {
        continue;
      }
      self.magazine = self.magazine.saturating_sub(got);
      taken = taken.plus(got);
      let after = craft.loaded(weapon_id).plus(got);
      if let Some(load) = craft.loaded.get_mut(weapon_id) {
        *load = after;
      }
    }
    (!taken.is_empty()).then_some(taken)
  }

  /// Whether the craft at `index` has a mount below its load that the
  /// stores could fill.
  #[must_use]
  pub fn craft_wants_rearming(&self, index: usize) -> bool {
    self.embarked.get(index).is_some_and(|craft| {
      (0..craft.weapons().len()).any(|weapon_id| !craft.reload_from(self.magazine, weapon_id, None).0.is_empty())
    })
  }
}

impl PartialOrd for Ship {
  fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
    self.name.partial_cmp(&other.name)
  }
}

impl Default for Ship {
  fn default() -> Self {
    let mut ship = Ship::new(
      "Default".to_string(),
      Vec3::zero(),
      Vec3::zero(),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );
    ship.fixup_current_values();
    ship
  }
}

impl Entity for Ship {
  fn get_name(&self) -> &str {
    &self.name
  }

  fn set_name(&mut self, name: String) {
    self.name = name;
  }

  fn get_position(&self) -> Vec3 {
    self.position
  }

  fn set_position(&mut self, position: Vec3) {
    self.position = position;
  }

  fn get_velocity(&self) -> Vec3 {
    self.velocity
  }

  fn set_velocity(&mut self, velocity: Vec3) {
    self.velocity = velocity;
  }
}

impl Ship {
  /// Flies the ship for one turn in empty space: see [`Ship::update_among`].
  ///
  /// # Returns
  /// What became of her, if she did not simply fly on.
  pub fn update(&mut self) -> Option<UpdateAction> {
    self.update_among(&[])
  }

  /// The body she will crash into if she flies her plan for the next `turns`
  /// turns among `bodies` (as they are as the first of them starts), or
  /// `None` if she will not. Flown on a copy of her with the turn's own code.
  #[must_use]
  pub fn crash_ahead(&self, bodies: &[Body], turns: u32) -> Option<String> {
    self.crash_turn(bodies, turns).map(|(_, body)| body)
  }

  /// [`Ship::update_among`] with nothing logged: for a look ahead flown on a
  /// copy of her, which runs for every ship each time the world is sent and
  /// would otherwise bury the log of the turns really played.
  pub fn fly_quietly(&mut self, bodies: &[Body]) -> Option<UpdateAction> {
    tracing::subscriber::with_default(tracing::subscriber::NoSubscriber::default(), || self.update_among(bodies))
  }

  /// As [`Ship::crash_ahead`], with the turn she hits in: 1 is the coming turn.
  #[must_use]
  pub fn crash_turn(&self, bodies: &[Body], turns: u32) -> Option<(u32, String)> {
    // Far from every body nothing can go wrong, and copying her every turn
    // would cost every fight in deep space.
    let thrust = f64::from(self.max_acceleration()) * G;
    let reach = gravity::within_reach(
      bodies,
      self.position,
      self.velocity.magnitude(),
      thrust,
      f64::from(turns) * DELTA_TIME_F64,
    );
    if self.current_hull == 0 || !reach {
      return None;
    }
    let mut ship = self.clone();
    (0..turns).find_map(|turn| {
      let now = gravity::later(bodies, f64::from(turn) * DELTA_TIME_F64);
      // A ship whose plan has come to setting her down is set down at the
      // start of a turn if she is low and slow enough, so she never flies on
      // into the ground.
      let landing = ship
        .plan
        .setting_down()
        .and_then(|name| now.iter().find(|body| body.name == name));
      if landing.is_some_and(|body| gravity::touchdown(body, ship.position, ship.velocity).is_some()) {
        return Some(None);
      }
      match ship.fly_quietly(&now) {
        Some(UpdateAction::ShipCrashed { body }) => Some(Some((turn + 1, body))),
        Some(_) => Some(None),
        None => None,
      }
    })?
  }

  /// Move the ship through a round among `bodies`, as they are when the
  /// round starts.
  ///
  /// Out of reach of every body she flies her plan as written. Within reach
  /// she flies it through the pull (see [`crate::gravity`]): a ship that can
  /// burn holds her course as far as her drive allows, one that cannot
  /// falls, and either is lost if she meets a surface.
  pub fn update_among(&mut self, bodies: &[Body]) -> Option<UpdateAction> {
    debug!("(Ship.update) Updating ship {:?}", self.name);

    // If our ship is blown up, just return that effect (no need to do anything else)
    if self.current_hull == 0 {
      debug!("(Ship.update) Ship {} is destroyed.", self.name);
      return Some(UpdateAction::ShipDestroyed);
    }

    // A landed ship rests where she is on her body and moves with it, until
    // a plan lifts her off.
    if let Some(landed) = self.landed.take() {
      if self.plan.empty() || !self.can_accelerate() {
        if let Some(body) = bodies.iter().find(|body| body.name == landed.body) {
          self.position = body.position_at(DELTA_TIME_F64) + landed.at;
          self.velocity = body.velocity;
          self.held_still = true;
          self.landed = Some(landed);
          return None;
        }
      }
    }

    // Evasive action is thrust held back to dodge with (CRB p. 171), so a
    // ship dodging is not holding still even if she burns nothing.
    let evading = self.dodge_thrust > 0;
    let (start_position, start_velocity) = (self.position, self.velocity);
    // What she does this round, a leg at a time, for flying it again among
    // the bodies if any is close enough to matter.
    let mut legs: Vec<gravity::Leg> = Vec::new();
    // A ship pinned by a flight operation spends no Thrust (HG p. 61): she
    // coasts, keeping her plan for when the deck is clear.
    if self.pinned || self.plan.empty() || !self.can_accelerate() {
      // Just move at current velocity. A ship that cannot fly its plan this
      // round keeps it, and picks it up again once the station is back.
      self.held_still = !evading;
      self.position += self.velocity * DELTA_TIME_F64;
      // A ship with grav-comp off goes on falling: only her burns wait.
      legs.push(gravity::Leg {
        acceleration: Vec3::zero(),
        seconds: DELTA_TIME_F64,
        grav_comp_off: self.plan.grav_comp_off(),
      });
      debug!(
        "(Ship.update) No acceleration for {}: move at velocity {:0.0?} for time {}, position now {:0.0?}",
        self.name, self.velocity, DELTA_TIME, self.position
      );
    } else {
      // Adjust time in case max acceleration has changed due to combat damage.  Note this might be simplistic and require a new plan but that is up
      // to the user to notice and fix.
      let max_thrust = f64::from(self.max_acceleration());
      self.plan.ensure_thrust_limit(max_thrust * G);
      let moves = self.plan.advance_time(DELTA_TIME);
      let mut thrust_spent = false;

      // left_over will be any time left after the last acceleration.  We apply last velocity only after the
      // last acceleration as otherwise the accelerations are applied back to back. i.e. when you take
      // your foot off the accelerator cruise at last velocity.
      let mut left_over = DELTA_TIME_F64;
      for operation in moves.operations() {
        let old_velocity: Vec3 = self.velocity;
        let accel = operation.acceleration();
        let duration = operation.seconds().unwrap_or(0);
        thrust_spent |= duration > 0 && accel.magnitude() > 0.0;
        #[allow(clippy::cast_precision_loss)]
        let duration: f64 = duration as f64;
        legs.push(gravity::Leg {
          acceleration: accel,
          seconds: duration,
          grav_comp_off: operation.grav_comp_off(),
        });
        self.velocity += accel * duration;
        self.position += (old_velocity + self.velocity) / 2.0 * duration;
        left_over = (left_over - duration).max(0.);

        debug!(
          "(Ship.update) Accelerate {} at {:0.3?} m/s^2 for time {}",
          self.name, accel, duration
        );
        debug!(
          "(Ship.update) For ship {}: New velocity: {:0.0?} New position: {:0.0?}",
          self.name, self.velocity, self.position
        );
      }

      self.held_still = !thrust_spent && !evading;

      // Don't compare just to zero as there will be round-off error.
      if left_over > 0.01 {
        self.position += self.velocity * left_over;
        // With her plan done she coasts, held against any pull.
        legs.push(gravity::Leg {
          acceleration: Vec3::zero(),
          seconds: left_over,
          grav_comp_off: false,
        });

        debug!(
          "(Ship.update) {} cruises at {:0.3?} m/s for time {} to position {:0.0?}",
          self.name, self.velocity, left_over, self.position
        );
      }
    }

    let limit = self.can_accelerate().then(|| f64::from(self.max_acceleration()) * G);
    let hardest = legs.iter().map(|leg| leg.acceleration.magnitude()).fold(0.0, f64::max);
    if gravity::within_reach(bodies, start_position, start_velocity.magnitude(), hardest, DELTA_TIME_F64) {
      let flown = gravity::fly_legs(bodies, start_position, start_velocity, &legs, limit);
      self.position = flown.position;
      self.velocity = flown.velocity;
      if let Some(impact) = flown.impact {
        debug!("(Ship.update) {} crashed into {}.", self.name, impact.body);
        self.current_hull = 0;
        return Some(UpdateAction::ShipCrashed { body: impact.body });
      }
    }

    None
  }
}

/*
impl PartialEq for Ship {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.position == other.position
            && self.velocity == other.velocity
            && self.plan == other.plan
    }
}
 */

serde_with::serde_conv!(
    pub TemplateNameOnly,
    Arc<ShipDesignTemplate>,
    |t: &Arc<ShipDesignTemplate>| t.name.clone(),
    |value: String| -> Result<_, String> {
        get_ship_template_for_deserialization(&value).map_or_else(
          || { error!("(Deserializing Ship) Could not find design {value}"); Err("Could not find design".to_string()) },
          |t| Ok(t.clone()) )
    }
);

enum ShipTemplateFileOutcome {
  // Boxed: a design is far larger than an error pair, and an enum is as big as
  // its largest variant however rare that variant's size is.
  Loaded(Box<ShipDesignTemplate>),
  ParseError(String, String),
  ReadError(String, String),
}

/// Load every ship design from a directory of per-design JSON files.
///
/// Each file in the directory must contain a single `ShipDesignTemplate`
/// JSON object (not an array).
///
/// Per-file failures are split:
/// * **Read errors** (network/auth/transient) cause the WHOLE load to fail,
///   which leaves the watcher's directory fingerprint un-advanced so the
///   next poll retries. This is the self-healing path for a cold-start
///   GCS metadata-server flake — without it, a transient auth blip during
///   startup can permanently wedge the registry until restart.
/// * **Parse errors** (permanent — malformed JSON, wrong shape) are logged
///   and skipped. Otherwise one corrupt file would block every reload
///   forever. Once the operator fixes/removes the file the directory
///   fingerprint changes and we naturally re-attempt.
///
/// # Errors
///
/// Returns `Err` if listing the directory fails OR if any per-file read
/// fails. Per-file parse errors are not propagated.
pub async fn load_ship_templates_from_dir(
  dir: &str,
) -> Result<HashMap<String, Arc<ShipDesignTemplate>>, Box<dyn std::error::Error>> {
  let entries = list_local_or_cloud_dir(dir).await?;
  let dir_normalized = dir.trim_end_matches('/').to_string();

  // Bounded fan-out: see `MAX_CONCURRENT_DIR_FILE_READS`. Results arrive out of
  // order, which is fine — they go straight into a `HashMap` keyed by name.
  let results = stream::iter(entries)
    .map(|entry| {
      let path = format!("{dir_normalized}/{entry}");
      async move {
        match read_local_or_cloud_file(&path).await {
          Ok(body) => match serde_json::from_slice::<ShipDesignTemplate>(&body) {
            Ok(mut template) => {
              template.weapons = form_batteries(&template.weapons, template.displacement);
              // A hull the formula does not give is loaded as stated -- a
              // published figure is the design's -- but said, so a typo in a
              // new design is seen.
              if let Some(note) = crate::rules_tables::hull_points_note(template.displacement, template.hull) {
                warn!("(load_ship_templates_from_dir) {path}: {note}");
              }
              // A spinal the book would not build is refused with the design,
              // rather than fired at a size it cannot be.
              match template.spinal_problems().first() {
                Some(problem) => ShipTemplateFileOutcome::ParseError(path, problem.clone()),
                None => ShipTemplateFileOutcome::Loaded(Box::new(template)),
              }
            }
            Err(e) => ShipTemplateFileOutcome::ParseError(path, format!("parse error: {e}")),
          },
          Err(e) => ShipTemplateFileOutcome::ReadError(path, format!("read error: {e}")),
        }
      }
    })
    .buffer_unordered(MAX_CONCURRENT_DIR_FILE_READS)
    .collect::<Vec<_>>()
    .await;

  let mut table = HashMap::new();
  let mut read_errors: Vec<String> = Vec::new();
  for r in results {
    match r {
      ShipTemplateFileOutcome::Loaded(template) => {
        table.insert(template.name.clone(), Arc::new(*template));
      }
      ShipTemplateFileOutcome::ParseError(path, msg) => {
        warn!("(load_ship_templates_from_dir) Skipping {path}: {msg}");
      }
      ShipTemplateFileOutcome::ReadError(path, msg) => {
        read_errors.push(format!("{path}: {msg}"));
      }
    }
  }
  if !read_errors.is_empty() {
    return Err(
      format!(
        "Failed to read {} of {} ship-design file(s): {}",
        read_errors.len(),
        read_errors.len() + table.len(),
        read_errors.join("; ")
      )
      .into(),
    );
  }
  Ok(table)
}

/// Test support: serializes access to the process-wide `SHIP_TEMPLATES`
/// registry.
///
/// `config_test_ship_templates` replaces that registry wholesale, so a test
/// that installs a registry of its own and then asserts on it can have its
/// entries wiped by any other test re-seeding the registry concurrently. Such
/// a test holds this lock for its whole body (acquiring it with
/// `lock_ship_templates_for_test` and re-seeding via
/// `config_test_ship_templates_locked`); the ordinary re-seeding path only
/// takes it around its own write, which is enough to keep it out of the
/// exclusive window.
///
/// This is a `tokio::sync::Mutex` rather than a `std::sync::Mutex` both
/// because holders await while holding it and because it has no poisoning: a
/// test that panics releases the lock cleanly instead of cascading "poisoned
/// lock" failures across the rest of the suite.
static SHIP_TEMPLATE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Take exclusive ownership of the global ship-template registry for the
/// duration of a test. Hold the returned guard for as long as the test depends
/// on the contents it installs. See [`SHIP_TEMPLATE_TEST_LOCK`].
#[cfg(test)]
pub async fn lock_ship_templates_for_test() -> tokio::sync::MutexGuard<'static, ()> {
  SHIP_TEMPLATE_TEST_LOCK.lock().await
}

/// Helper method that loads ship templates from the default templates
/// directory. Used by tests to seed the global registry from a known
/// good fixture.
///
/// # Panics
///
/// If the directory cannot be listed.
pub async fn config_test_ship_templates() {
  let templates = load_test_ship_templates().await;
  let _lock = SHIP_TEMPLATE_TEST_LOCK.lock().await;
  replace_ship_templates(templates);
}

/// Same as [`config_test_ship_templates`], for callers that already hold the
/// guard from [`lock_ship_templates_for_test`]. The lock is not reentrant, so
/// those callers must not take it a second time.
///
/// # Panics
///
/// If the directory cannot be listed.
#[cfg(test)]
pub async fn config_test_ship_templates_locked(_lock: &tokio::sync::MutexGuard<'static, ()>) {
  replace_ship_templates(load_test_ship_templates().await);
}

async fn load_test_ship_templates() -> ShipTemplateTable {
  load_ship_templates_from_dir(DEFAULT_SHIP_TEMPLATES_DIR)
    .await
    .expect("Unable to load ship templates directory.")
}

/// What a new ship has running: everything it owns that the computer can
/// manage, free software first, then the rest in the order the design lists.
///
/// Jump Control is the exception and starts stopped. Jumping is a deliberate
/// act and the program is expensive -- on a Computer/5 it is the entire
/// machine -- so a ship that comes up with it running has no Bandwidth for
/// the fight it is in, nor a point spare for a sensor hand-off. The
/// astrogator switches it on when there is somewhere to go.
///
/// Anti-Hijack starts stopped too: it guards against boarders and intruders,
/// which space combat here never brings, so running it would only spend
/// Bandwidth a fighting ship needs. It can still be started by hand.
fn initial_running(design: &ShipDesignTemplate) -> Vec<Software> {
  let mut running: Vec<Software> = design.software.iter().copied().filter(Software::always_running).collect();
  let mut used = 0;
  for package in design
    .software
    .iter()
    .filter(|p| !p.always_running() && !matches!(p.kind, SoftwareKind::JumpControl | SoftwareKind::AntiHijack))
  {
    let capacity = if package.kind == SoftwareKind::JumpControl && design.computer_bis {
      design.computer + 5
    } else {
      design.computer
    };
    if used + package.bandwidth() <= capacity {
      used += package.bandwidth();
      running.push(*package);
    }
  }
  running
}

/// Processing at which a computer is one of the cores capital ships carry
/// (High Guard p. 14). Cores multiply available Bandwidth by ten for sensor
/// hand-off, which is how a carrier feeds a squadron.
const COMPUTER_CORE_PROCESSING: u32 = 40;

/// A mount as the pilot fires it from the helm ([`Ship::pilot_guns`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PilotGuns {
  /// A single turret: one a round, and nothing else with it.
  Turret,
  /// A fixed mount: any number of them a round.
  Fixed,
}

impl PilotGuns {
  /// Says how a pilot could fire a mount, going by the kind of mount alone.
  ///
  /// # Arguments
  /// * `weapon` - The mount, with the guns in it.
  ///
  /// # Returns
  /// The kind of mount it is to the pilot, or `None` if it needs a gunner.
  fn of(weapon: &Weapon) -> Option<Self> {
    match weapon.mount {
      WeaponMount::FixedMount => Some(PilotGuns::Fixed),
      WeaponMount::Turret if weapon.count == 1 => Some(PilotGuns::Turret),
      WeaponMount::Turret
      | WeaponMount::Barbette
      | WeaponMount::Bay(_)
      | WeaponMount::Battery(_)
      | WeaponMount::Spinal { .. } => None,
    }
  }
}

/// The crew a ship sails with: the one it was given, else the design's, else
/// a nameless one.
///
/// A crew arrived at by default mans every mount, at skill 0 where nothing
/// better is stated -- a ship nobody wrote a crew for is a crewed ship whose
/// names we do not know, not a derelict with empty gun positions. Leaving a
/// seat deliberately empty is something a scenario says by giving a crew
/// whose gunnery list is shorter than the ship has mounts.
fn crewed_or_default(crew: Option<Crew>, design: &ShipDesignTemplate, mounts: usize) -> Crew {
  if let Some(crew) = crew {
    return crew;
  }
  let mut crew = design.crew_skills.clone().unwrap_or_default();
  while crew.gunners() < mounts {
    crew.add_gunnery(0);
  }
  crew
}

/// Makes the pilot of a one-seat craft her gunner too.
///
/// A design with a crew of one has nobody aboard but the pilot, so a gunner
/// listed for her is the pilot under another heading. A craft with any mount
/// that a pilot cannot fire keeps her crew as written, since moving the
/// gunner would leave that mount with nobody to fire it.
///
/// # Arguments
/// * `crew` - The crew as written, or as the design or the default gives it.
/// * `design` - The craft's design, whose `crew` is the number of people aboard.
/// * `weapons` - The mounts the craft carries, which may differ from the design's.
///
/// # Returns
/// The crew, with the best gunner's skill as the pilot's own Gunner skill
/// (unless the pilot's is already higher) and no separate gunners, on a
/// one-seat craft. Any other crew comes back unchanged.
fn seat_lone_pilot(mut crew: Crew, design: &ShipDesignTemplate, weapons: &[Weapon]) -> Crew {
  if design.crew == 1 && weapons.iter().all(|weapon| PilotGuns::of(weapon).is_some()) {
    crew.merge_gunners_into_pilot();
  }
  crew
}

/// What a sensor suite draws (High Guard p. 23).
#[must_use]
pub fn sensor_power(sensors: Sensors) -> u32 {
  match sensors {
    Sensors::Basic => 0,
    Sensors::Civilian => 1,
    Sensors::Military => 2,
    Sensors::Improved => 4,
    Sensors::Advanced => 6,
  }
}

/// What is wrong with the spinal mounts in `weapons` on a hull of
/// `displacement` tons at `tl`, one line each.
#[must_use]
pub fn spinal_problems(weapons: &[Weapon], displacement: u32, tl: u8) -> Vec<String> {
  weapons
    .iter()
    .filter_map(|weapon| crate::rules_tables::spinal_problem(weapon, displacement, tl))
    .collect()
}

/// The tons and Hardpoints of a spinal mount on a design at `design_tl`
/// (High Guard pp. 34-35), or `None` for any other mount or a spinal that
/// cannot be built.
#[cfg(test)]
#[must_use]
pub fn spinal_size(weapon: &Weapon, design_tl: u8) -> Option<(u32, u32)> {
  let WeaponMount::Spinal { multiple, tl } = weapon.mount else {
    return None;
  };
  let tons = crate::rules_tables::spinal_tons(weapon.primary_kind(), multiple, tl.unwrap_or(design_tl))?;
  Some((tons, crate::rules_tables::spinal_hardpoints(tons)))
}

/// What one mount draws with everything in it running: the mount itself, plus
/// each gun bolted into it.
#[must_use]
pub fn weapon_mount_power(weapon: &Weapon) -> u32 {
  let class = MountClass::from(&weapon.mount);
  let guns: u32 = weapon
    .guns
    .iter()
    .map(|gun| crate::rules_tables::weapon_power(gun.kind, class).unwrap_or(0) * gun.power_percent() / 100)
    .sum();
  // A spinal draws for every multiple of its Base Size (High Guard p. 35).
  let guns = guns * u32::from(weapon.mount.spinal_multiple().unwrap_or(1));
  // A battery draws for every mount in it.
  (guns + crate::rules_tables::mount_power(class)) * u32::from(weapon.mounts())
}

impl ShipDesignTemplate {
  /// What is wrong with this design's spinal mounts, one line each: see
  /// [`crate::rules_tables::spinal_problem`]. Empty for a design without any.
  #[must_use]
  pub fn spinal_problems(&self) -> Vec<String> {
    spinal_problems(&self.weapons, self.displacement, self.tl)
  }

  /// The Thrust a given amount of Power will drive, capped by what the drive
  /// is rated for: 10% of the hull's tonnage per point of Thrust (High Guard
  /// p. 16), less a quarter for each Energy Efficient advantage.
  #[must_use]
  pub fn thrust_from_power(&self, power_for_drive: u32) -> u8 {
    if self.displacement == 0 {
      return self.maneuver;
    }
    // In u64: a big station's Power times ten passes u32.
    (u64::from(power_for_drive) * 10 * 100 / (u64::from(self.displacement) * u64::from(self.drive_power_percent())))
      .try_into()
      .unwrap_or(u8::MAX)
      .min(self.maneuver)
  }

  /// The share of the usual Power the manoeuvre drive draws, in percent:
  /// 100 less 25 for each Energy Efficient advantage, down to 25.
  #[must_use]
  pub fn drive_power_percent(&self) -> u32 {
    100 - 25 * u32::from(self.drive_energy_efficient.min(3))
  }

  /// Power the manoeuvre drive draws at a Thrust: 10% of the hull per
  /// Thrust, rounded up, as a design sheet rounds it. Worked out whole, not
  /// as a tenth of the hull first: that truncated a 16-ton fighter's tenth to
  /// 1, drew 8 for Thrust 8 where it needs 12.8, and
  /// [`thrust_from_power`](Self::thrust_from_power) then gave her Thrust 5.
  #[must_use]
  pub fn drive_power(&self, thrust: u8) -> u32 {
    let tenths = u64::from(self.displacement) * u64::from(thrust) * u64::from(self.drive_power_percent());
    u32::try_from(tenths.div_ceil(1_000)).unwrap_or(u32::MAX)
  }

  /// The tonnage the ship can use: all of it, but for a planetoid's.
  #[must_use]
  pub fn usable_tons(&self) -> u32 {
    self
      .hull_configuration
      .map_or(self.displacement, |config| self.displacement * config.usable_percent() / 100)
  }

  /// Power basic systems draw: "20% of the total tonnage of the hull" (High
  /// Guard p. 16), which for a planetoid is the space it can use -- the
  /// book's Jaellemo draws 6,500 on 50,000 tons, a fifth of its 32,500.
  #[must_use]
  pub fn basic_power(&self) -> u32 {
    self.usable_tons() / 5
  }

  /// Power every screen of `kind` draws, less for Energy Efficient screens.
  #[must_use]
  pub fn screen_power(&self, kind: ScreenType) -> u32 {
    let count = u32::try_from(self.screens.iter().filter(|screen| **screen == kind).count()).unwrap_or(u32::MAX);
    let advantages = self.screen_energy_efficient.get(&kind).copied().unwrap_or(0).min(3);
    count * kind.power() * (100 - 25 * u32::from(advantages)) / 100
  }

  // Making this overly simplistic for now.  Assume for power usage that
  // basic systems and sensors are prioritized, and we ignore weapons.
  #[cfg(test)]
  #[must_use]
  pub fn best_thrust(&self, current_power: u32) -> u8 {
    // First take out basic ship systems.
    let power = current_power.saturating_sub(self.basic_power());
    // Now adjust for sensors.  If we subtract all the power then we have no power left.
    let power = power.saturating_sub(match self.sensors {
      Sensors::Basic => 0,
      Sensors::Civilian => 1,
      Sensors::Military => 2,
      Sensors::Improved => 4,
      Sensors::Advanced => 6,
    });

    if power == 0 {
      return 0;
    }

    // Power left for thrust is one thrust per 10% of ship displacement in
    // power units, less for an Energy Efficient drive.
    self.thrust_from_power(power)
  }
}

impl PartialOrd for Weapon {
  fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for Weapon {
  fn cmp(&self, other: &Self) -> std::cmp::Ordering {
    // Could write this more efficiently as many identical outcomes
    // but seems more readable when expanded.
    #[allow(clippy::match_same_arms)]
    match (&self.mount, &other.mount) {
      // A spinal mount is the ship's main armament, so it leads.
      (WeaponMount::Spinal { .. }, WeaponMount::Spinal { .. }) => self.kinds().cmp(&other.kinds()),
      (WeaponMount::Spinal { .. }, _) => std::cmp::Ordering::Less,
      (_, WeaponMount::Spinal { .. }) => std::cmp::Ordering::Greater,
      (WeaponMount::Bay(BaySize::Large), WeaponMount::Bay(BaySize::Large)) => self.kinds().cmp(&other.kinds()),
      (WeaponMount::Bay(BaySize::Large), _) => std::cmp::Ordering::Less,
      (WeaponMount::Bay(BaySize::Medium), WeaponMount::Bay(BaySize::Large)) => std::cmp::Ordering::Greater,
      (WeaponMount::Bay(BaySize::Medium), WeaponMount::Bay(BaySize::Medium)) => self.kinds().cmp(&other.kinds()),
      (WeaponMount::Bay(BaySize::Medium), _) => std::cmp::Ordering::Less,
      (WeaponMount::Bay(BaySize::Small), WeaponMount::Bay(BaySize::Large)) => std::cmp::Ordering::Greater,
      (WeaponMount::Bay(BaySize::Small), WeaponMount::Bay(BaySize::Medium)) => std::cmp::Ordering::Greater,
      (WeaponMount::Bay(BaySize::Small), WeaponMount::Bay(BaySize::Small)) => self.kinds().cmp(&other.kinds()),
      (WeaponMount::Bay(BaySize::Small), _) => std::cmp::Ordering::Less,
      (WeaponMount::Barbette, _) => std::cmp::Ordering::Less,
      (WeaponMount::Turret, WeaponMount::Bay(_)) => std::cmp::Ordering::Greater,
      (WeaponMount::Turret, WeaponMount::Barbette) => std::cmp::Ordering::Greater,
      (WeaponMount::Turret, WeaponMount::Turret) => self.kinds().cmp(&other.kinds()),
      // A fixed mount is the least capable mount, so it sorts after everything else.
      (WeaponMount::Turret, WeaponMount::FixedMount) => std::cmp::Ordering::Less,
      // A battery is real hardware but not a gun, so it sits between the
      // turrets and the fixed mounts.
      (WeaponMount::Turret, WeaponMount::Battery(_)) => std::cmp::Ordering::Less,
      (WeaponMount::Battery(_), WeaponMount::Battery(_)) => self.kinds().cmp(&other.kinds()),
      (WeaponMount::Battery(_), WeaponMount::FixedMount) => std::cmp::Ordering::Less,
      (WeaponMount::Battery(_), _) => std::cmp::Ordering::Greater,
      (WeaponMount::FixedMount, WeaponMount::FixedMount) => self.kinds().cmp(&other.kinds()),
      (WeaponMount::FixedMount, _) => std::cmp::Ordering::Greater,
    }
  }
}

impl Sensors {
  #[must_use]
  pub fn max(lhs: Sensors, rhs: Sensors) -> Sensors {
    if lhs > rhs {
      lhs
    } else {
      rhs
    }
  }
}
impl From<Sensors> for i32 {
  fn from(s: Sensors) -> Self {
    match s {
      Sensors::Basic => -4,
      Sensors::Civilian => -2,
      Sensors::Military => 0,
      Sensors::Improved => 1,
      Sensors::Advanced => 2,
    }
  }
}

impl From<Sensors> for String {
  fn from(s: Sensors) -> Self {
    match s {
      Sensors::Basic => "Basic".to_string(),
      Sensors::Civilian => "Civilian".to_string(),
      Sensors::Military => "Military".to_string(),
      Sensors::Improved => "Improved".to_string(),
      Sensors::Advanced => "Advanced".to_string(),
    }
  }
}

impl std::ops::Sub<i32> for Sensors {
  type Output = Sensors;

  fn sub(self, rhs: i32) -> Self::Output {
    // Know that this enum isn't so big this can overflow
    #[allow(clippy::cast_possible_wrap)]
    let int_rep = self as u32 as i32;
    if int_rep - rhs <= 0 {
      Sensors::Basic
    } else {
      // Because of the check above this can never go below 0 so is safe
      #[allow(clippy::cast_sign_loss)]
      Sensors::from_repr((int_rep - rhs) as usize).unwrap()
    }
  }
}

impl From<Stealth> for i32 {
  fn from(s: Stealth) -> Self {
    match s {
      Stealth::Basic | Stealth::Improved => -2,
      Stealth::Enhanced => -4,
      Stealth::Advanced => -6,
    }
  }
}

impl From<Stealth> for String {
  fn from(s: Stealth) -> Self {
    match s {
      Stealth::Basic => "Basic".to_string(),
      Stealth::Improved => "Improved".to_string(),
      Stealth::Enhanced => "Enhanced".to_string(),
      Stealth::Advanced => "Advanced".to_string(),
    }
  }
}

impl From<WeaponType> for String {
  fn from(w: WeaponType) -> Self {
    String::from(&w)
  }
}

impl From<&WeaponType> for String {
  fn from(w: &WeaponType) -> Self {
    match w {
      WeaponType::Beam => "beam laser".to_string(),
      WeaponType::Pulse => "pulse laser".to_string(),
      WeaponType::Missile => "missile".to_string(),
      WeaponType::Sand => "sand".to_string(),
      WeaponType::Particle => "particle beam".to_string(),
      WeaponType::Torpedo => "torpedo".to_string(),
      WeaponType::Fusion => "fusion gun".to_string(),
      WeaponType::Plasma => "plasma gun".to_string(),
      WeaponType::Railgun => "railgun".to_string(),
      WeaponType::Meson => "meson gun".to_string(),
      WeaponType::MassDriver => "mass driver".to_string(),
      WeaponType::Repulsor => "repulsor".to_string(),
      WeaponType::Ion => "ion cannon".to_string(),
      WeaponType::PointDefense => "point defence battery".to_string(),
    }
  }
}

/// What a spinal mount of this kind is called: "meson spinal mount".
#[must_use]
pub fn spinal_name(kind: WeaponType) -> String {
  let kind = match kind {
    WeaponType::Meson => "meson".to_string(),
    WeaponType::Particle => "particle".to_string(),
    other => String::from(&other),
  };
  format!("{kind} spinal mount")
}

impl From<&Weapon> for String {
  fn from(w: &Weapon) -> Self {
    // A mixed turret is named by its contents rather than by a single kind:
    // "pulse laser x2, sandcaster triple turret".
    let contents = if w.is_uniform() {
      String::from(&w.primary_kind())
    } else {
      w.kinds()
        .iter()
        .map(|kind| {
          let count = w.count_of(*kind);
          if count > 1 {
            format!("{} x{count}", String::from(kind))
          } else {
            String::from(kind)
          }
        })
        .collect::<Vec<_>>()
        .join(", ")
    };

    let name = match &w.mount {
      WeaponMount::Turret => match w.guns.len() {
        1 => format!("{contents} single turret"),
        2 => format!("{contents} double turret"),
        3 => format!("{contents} triple turret"),
        size => format!("{contents} turret of {size}"),
      },
      WeaponMount::FixedMount => format!("{contents} fixed mount"),
      WeaponMount::Barbette => format!("{contents} barbette"),
      WeaponMount::Bay(BaySize::Small) => format!("{contents} small bay"),
      WeaponMount::Bay(BaySize::Medium) => format!("{contents} medium bay"),
      WeaponMount::Bay(BaySize::Large) => format!("{contents} large bay"),
      // The grade is the whole identity of a battery, so name it rather than
      // falling back on the weapon kind.
      WeaponMount::Battery(grade) => {
        let numeral = match grade {
          1 => "I",
          2 => "II",
          3 => "III",
          _ => "?",
        };
        format!("point defence battery (Type {numeral})")
      }
      // "Spinal – meson (TL15) – 5x" on a record sheet (High Guard p. 35); the
      // TL is the design's unless stated, which a weapon alone cannot know.
      WeaponMount::Spinal { multiple, .. } => format!("{} ({multiple}×)", spinal_name(w.primary_kind())),
    };
    // "Particle barbette ×12 (battery)": the mount, how many of it, and
    // that they fire as one.
    if w.mounts() > 1 {
      format!("{name} ×{} (battery)", w.mounts())
    } else {
      name
    }
  }
}

impl WeaponType {
  /// Looks up this weapon's stats in a mount (High Guard pp. 28-36).
  ///
  /// # Arguments
  /// * `mount` - The mount the weapon is fitted in.
  ///
  /// # Returns
  /// The weapon's stats there, or `None` where the rules do not sell it in
  /// that mount.
  #[must_use]
  pub fn profile(self, mount: &WeaponMount) -> Option<WeaponProfile> {
    crate::rules_tables::profile_for(self, mount)
  }

  #[must_use]
  pub fn is_laser(&self) -> bool {
    matches!(self, WeaponType::Beam | WeaponType::Pulse)
  }

  /// Whether sand thrown at this weapon's shot thickens the armour against
  /// it. The Core Rulebook's Disperse Sand names only lasers, but High Guard
  /// has sandcasters "protect ships from laser, energy and particle weapons"
  /// (p. 29), and Fleet Battles spells the energy weapons out as "fusion and
  /// plasma guns" (p. 119). Callisto plays it to High Guard; see FAQ.md.
  #[must_use]
  pub fn sand_counters(&self) -> bool {
    matches!(
      self,
      WeaponType::Beam | WeaponType::Pulse | WeaponType::Particle | WeaponType::Fusion | WeaponType::Plasma
    )
  }

  // Range used to be a property of the weapon alone, but it is not: a railgun
  // reaches Short from a turret and Medium from a barbette, and a particle beam
  // only reaches Distant out of a large bay.  Ask the profile instead —
  // `WeaponProfile::reaches`.
}

impl From<ShipSystem> for String {
  fn from(s: ShipSystem) -> Self {
    match s {
      ShipSystem::Hull => "hull".to_string(),
      ShipSystem::Armor => "armor".to_string(),
      ShipSystem::Jump => "jump drive".to_string(),
      ShipSystem::Maneuver => "maneuver drive".to_string(),
      ShipSystem::Powerplant => "power plant".to_string(),
      ShipSystem::Crew => "crew".to_string(),
      ShipSystem::Weapon => "a weapon".to_string(),
      ShipSystem::Sensors => "sensors".to_string(),
      ShipSystem::Fuel => "fuel".to_string(),
      ShipSystem::Bridge => "bridge".to_string(),
      ShipSystem::Cargo => "cargo".to_string(),
    }
  }
}

#[derive(Debug)]
pub struct InvalidThrustError(String);

impl InvalidThrustError {
  #[must_use]
  pub fn get_msg(&self) -> String {
    self.0.clone()
  }
}

impl Error for InvalidThrustError {
  fn source(&self) -> Option<&(dyn Error + 'static)> {
    None
  }
}

impl std::fmt::Display for InvalidThrustError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "Invalid thrust attempted: {}", self.0)
  }
}

/// A burn held against any pull: an acceleration in m/s^2 and how many
/// seconds to hold it. The two legs of a plotted course are these.
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AccelPair(#[serde_as(as = "Vec3asVec")] pub Vec3, pub u64);

impl From<(Vec3, u64)> for AccelPair {
  fn from(tuple: (Vec3, u64)) -> Self {
    AccelPair(tuple.0, tuple.1)
  }
}

impl From<AccelPair> for (Vec3, u64) {
  fn from(val: AccelPair) -> Self {
    (val.0, val.1)
  }
}

impl AccelPair {
  #[must_use]
  pub fn in_limits(&self, limit: f64) -> bool {
    self.0.magnitude() <= limit + MAX_ACCEL_WIGGLE_ROOM
      || approx::relative_eq!(&self.0.magnitude(), &limit, max_relative = 1e-3)
  }
}

/// One thing a ship's flight plan has her do. A plan is these in order, and
/// is everything she will do: nothing is added to it as she flies.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, TS)]
#[serde(from = "WireOperation", into = "WireOperation")]
#[ts(as = "WireOperation")]
pub enum Operation {
  /// Accelerate at `acceleration` m/s^2 for `seconds` with grav-comp on: her
  /// computer burns against any pull as well, so the course keeps the shape
  /// it was plotted with. With no acceleration she holds her place against
  /// the pull.
  Burn { acceleration: Vec3, seconds: u64 },
  /// The same with grav-comp off: her drive adds `acceleration` m/s^2 and
  /// no more, so any pull acts on her. With no acceleration her drive is
  /// idle and she falls. It lasts `seconds`, or until she is given another
  /// plan. A ship in orbit is doing this with her drive idle, and one on
  /// her way to an orbit makes her burns this way.
  GravCompOff { acceleration: Vec3, seconds: Option<u64> },
  /// Set down on `body`, where she has been brought to a stop just above
  /// it. It takes no time, and ends the plan.
  SetDown { body: String },
}

/// An [`Operation`] as it is written: a burn with grav-comp on as the pair
/// it has always been, `[[x, y, z], seconds]`, and the others by name.
#[serde_as]
#[derive(Serialize, Deserialize, TS)]
#[serde(untagged)]
enum WireOperation {
  Burn(
    #[serde_as(as = "Vec3asVec")]
    #[ts(as = "[f64; 3]")]
    Vec3,
    u64,
  ),
  Named(NamedOperation),
}

#[serde_as]
#[derive(Serialize, Deserialize, TS)]
#[ts(optional_fields)]
enum NamedOperation {
  GravCompOff {
    #[serde_as(as = "Vec3asVec")]
    #[ts(as = "[f64; 3]")]
    acceleration: Vec3,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seconds: Option<u64>,
  },
  SetDown {
    body: String,
  },
}

impl From<WireOperation> for Operation {
  fn from(wire: WireOperation) -> Self {
    match wire {
      WireOperation::Burn(acceleration, seconds) => Operation::Burn { acceleration, seconds },
      WireOperation::Named(NamedOperation::GravCompOff { acceleration, seconds }) => {
        Operation::GravCompOff { acceleration, seconds }
      }
      WireOperation::Named(NamedOperation::SetDown { body }) => Operation::SetDown { body },
    }
  }
}

impl From<Operation> for WireOperation {
  fn from(operation: Operation) -> Self {
    match operation {
      Operation::Burn { acceleration, seconds } => WireOperation::Burn(acceleration, seconds),
      Operation::GravCompOff { acceleration, seconds } => {
        WireOperation::Named(NamedOperation::GravCompOff { acceleration, seconds })
      }
      Operation::SetDown { body } => WireOperation::Named(NamedOperation::SetDown { body }),
    }
  }
}

impl From<AccelPair> for Operation {
  fn from(pair: AccelPair) -> Self {
    Operation::Burn {
      acceleration: pair.0,
      seconds: pair.1,
    }
  }
}

impl Operation {
  /// Her drive idle with grav-comp off, so she falls: for `seconds`, or
  /// until she is given another plan.
  #[must_use]
  pub fn drive_idle(seconds: Option<u64>) -> Self {
    Operation::GravCompOff {
      acceleration: Vec3::zero(),
      seconds,
    }
  }

  /// What her drive adds while this is done, in m/s^2: nothing for a
  /// setting down.
  #[must_use]
  pub fn acceleration(&self) -> Vec3 {
    match self {
      Operation::Burn { acceleration, .. } | Operation::GravCompOff { acceleration, .. } => *acceleration,
      Operation::SetDown { .. } => Vec3::zero(),
    }
  }

  /// How long this takes, in seconds: `None` for one with no end.
  #[must_use]
  pub fn seconds(&self) -> Option<u64> {
    match self {
      Operation::Burn { seconds, .. } => Some(*seconds),
      Operation::GravCompOff { seconds, .. } => *seconds,
      Operation::SetDown { .. } => Some(0),
    }
  }

  /// Grav-comp is off while this is done: the pull is left to act, rather
  /// than burned against.
  #[must_use]
  pub fn grav_comp_off(&self) -> bool {
    matches!(self, Operation::GravCompOff { .. })
  }

  /// This does nothing but hold her where a pull would move her: a burn
  /// with grav-comp on of no acceleration, or of no time.
  fn holds_still(&self) -> bool {
    matches!(self, Operation::Burn { acceleration, seconds } if *seconds == 0 || *acceleration == Vec3::zero())
  }

  /// The first `seconds` of this, and what is left of it after, if anything.
  fn split(&self, seconds: u64) -> (Self, Option<Self>) {
    let cut = |all: u64| (seconds.min(all), all.saturating_sub(seconds));
    match self {
      Operation::Burn {
        acceleration,
        seconds: all,
      } => {
        let (taken, left) = cut(*all);
        let part = |seconds| Operation::Burn {
          acceleration: *acceleration,
          seconds,
        };
        (part(taken), (left > 0).then(|| part(left)))
      }
      Operation::GravCompOff {
        acceleration,
        seconds: all,
      } => {
        let part = |seconds| Operation::GravCompOff {
          acceleration: *acceleration,
          seconds: Some(seconds),
        };
        all.map_or_else(
          || (part(seconds), Some(self.clone())),
          |all| {
            let (taken, left) = cut(all);
            (part(taken), (left > 0).then(|| part(left)))
          },
        )
      }
      Operation::SetDown { .. } => (self.clone(), None),
    }
  }

  /// This and `next` are the same thing done one after the other, and can
  /// be written as one.
  fn joined(&self, next: &Self) -> Option<Self> {
    match (self, next) {
      (
        Operation::Burn { acceleration, seconds },
        Operation::Burn {
          acceleration: same,
          seconds: more,
        },
      ) if acceleration == same => Some(Operation::Burn {
        acceleration: *acceleration,
        seconds: seconds + more,
      }),
      (
        Operation::GravCompOff {
          acceleration,
          seconds: Some(seconds),
        },
        Operation::GravCompOff {
          acceleration: same,
          seconds: more,
        },
      ) if acceleration == same => Some(Operation::GravCompOff {
        acceleration: *acceleration,
        seconds: more.map(|more| seconds + more),
      }),
      _ => None,
    }
  }
}

/// Everything a ship is to do, in order: see [`Operation`]. A course plotted
/// through empty space is one or two burns with grav-comp on; a course onto
/// an orbit is as many burns with it off as it takes, the drive idle between
/// them and, with no end, after them.
///
/// When the plan runs out she coasts, her computer holding her against any
/// pull.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, TS)]
#[serde(from = "Vec<Option<Operation>>", into = "Vec<Operation>")]
#[ts(as = "Vec<Operation>")]
pub struct FlightPlan(Vec<Operation>);

impl From<Vec<Option<Operation>>> for FlightPlan {
  /// A plan as it is read: a missing second burn was once written as a
  /// null, which is dropped.
  fn from(operations: Vec<Option<Operation>>) -> Self {
    FlightPlan(operations.into_iter().flatten().collect())
  }
}

impl From<FlightPlan> for Vec<Operation> {
  /// A plan as it is written. One with nothing in it is written as a burn of
  /// no acceleration and no time, as it always was.
  fn from(plan: FlightPlan) -> Self {
    if plan.0.is_empty() {
      vec![AccelPair(Vec3::zero(), 0).into()]
    } else {
      plan.0
    }
  }
}

impl From<Vec<(Vec3, u64)>> for FlightPlan {
  fn from(vec: Vec<(Vec3, u64)>) -> Self {
    if vec.is_empty() {
      FlightPlan::default()
    } else {
      FlightPlan(vec.into_iter().map(|pair| AccelPair::from(pair).into()).collect())
    }
  }
}

fn renormalize(orig: Vec3, limit: f64) -> Vec3 {
  orig / orig.magnitude() * limit
}

impl Default for FlightPlan {
  fn default() -> Self {
    FlightPlan::acceleration(Vec3::zero())
  }
}

impl FlightPlan {
  /// A course of one or two held burns.
  #[must_use]
  pub fn new(first: AccelPair, second: Option<AccelPair>) -> Self {
    FlightPlan(std::iter::once(first).chain(second).map(Into::into).collect())
  }

  /// A plan of `operations` in order, with any that follow on from the one
  /// before written as one.
  #[must_use]
  pub fn of(operations: impl IntoIterator<Item = Operation>) -> Self {
    let mut plan: Vec<Operation> = Vec::new();
    for operation in operations {
      if let Some(last) = plan.last_mut() {
        if let Some(joined) = last.joined(&operation) {
          *last = joined;
          continue;
        }
      }
      plan.push(operation);
    }
    FlightPlan(plan)
  }

  // Constructor that creates a flight plan that just has a single acceleration.
  // We use this for a ship that is just accelerating in a single direction.
  #[must_use]
  pub fn acceleration(accel: Vec3) -> Self {
    FlightPlan::new((accel, DEFAULT_ACCEL_DURATION).into(), None)
  }

  /// Everything the plan has her do, in order.
  #[must_use]
  pub fn operations(&self) -> &[Operation] {
    &self.0
  }

  /// What her drive is adding now, in m/s^2: the acceleration of the first
  /// thing in the plan.
  #[must_use]
  pub fn burn(&self) -> Vec3 {
    self.0.first().map_or_else(Vec3::zero, Operation::acceleration)
  }

  /// The first thing in the plan as an acceleration and a time: nothing, for
  /// no time, if the plan has nothing in it.
  #[must_use]
  pub fn first(&self) -> AccelPair {
    self.leg(0).unwrap_or(AccelPair(Vec3::zero(), 0))
  }

  /// The second thing in the plan as an acceleration and a time, if it has one.
  #[must_use]
  pub fn second(&self) -> Option<AccelPair> {
    self.leg(1)
  }

  fn leg(&self, index: usize) -> Option<AccelPair> {
    self
      .0
      .get(index)
      .map(|operation| AccelPair(operation.acceleration(), operation.seconds().unwrap_or(0)))
  }

  #[must_use]
  pub fn has_second(&self) -> bool {
    self.0.len() > 1
  }

  /// How long the plan takes, in seconds: a fall with no end counts for nothing.
  #[must_use]
  pub fn duration(&self) -> u64 {
    self.0.iter().filter_map(Operation::seconds).sum()
  }

  /// Says whether her drive burns at all in the next part of the plan.
  ///
  /// # Arguments
  /// * `seconds` - How far into the plan to look, from its start.
  ///
  /// # Returns
  /// True if any acceleration starts before `seconds` have passed. Coasting,
  /// falling and setting down are not burns.
  #[must_use]
  pub fn burns_within(&self, seconds: u64) -> bool {
    let mut start: u64 = 0;
    for operation in &self.0 {
      if start >= seconds {
        return false;
      }
      let lasts = operation.seconds().unwrap_or(u64::MAX);
      if lasts > 0 && operation.acceleration().magnitude2() > 0.0 {
        return true;
      }
      start = start.saturating_add(lasts);
    }
    false
  }

  /// The plan has her do nothing: she coasts, held against any pull.
  #[must_use]
  pub fn empty(&self) -> bool {
    self.0.iter().all(Operation::holds_still)
  }

  /// Grav-comp is off now: the first thing in her plan leaves the pull to
  /// act on her.
  #[must_use]
  pub fn grav_comp_off(&self) -> bool {
    self.0.first().is_some_and(Operation::grav_comp_off)
  }

  /// The body she is to set down on next, if that is what her plan has come to.
  #[must_use]
  pub fn setting_down(&self) -> Option<&str> {
    match self.0.first() {
      Some(Operation::SetDown { body }) => Some(body),
      _ => None,
    }
  }

  /// The body the plan ends by setting her down on, if it does.
  #[must_use]
  pub fn lands_on(&self) -> Option<&str> {
    self.0.iter().find_map(|operation| match operation {
      Operation::SetDown { body } => Some(body.as_str()),
      _ => None,
    })
  }

  /// Make the plan one held burn.
  #[cfg(test)]
  pub fn set_first(&mut self, accel: Vec3, time: u64) {
    self.0 = vec![AccelPair(accel, time).into()];
  }

  /// Give the plan a second held burn after its first, in place of whatever
  /// followed it.
  #[cfg(test)]
  pub fn set_second(&mut self, accel: Vec3, time: u64) {
    if self.0.is_empty() {
      self.0.push(AccelPair(Vec3::zero(), 0).into());
    }
    self.0.truncate(1);
    self.0.push(AccelPair(accel, time).into());
  }

  /// Add `operation` to the end of the plan.
  pub fn push(&mut self, operation: Operation) {
    self.0.push(operation);
  }

  /// Drop what the plan has her do first.
  pub fn skip_first(&mut self) {
    if !self.0.is_empty() {
      self.0.remove(0);
    }
  }

  // Ensure the thrust limit on a flight plan. Limit is in m/s^2 (not G's)
  pub fn ensure_thrust_limit(&mut self, limit: f64) {
    for operation in &mut self.0 {
      if let Operation::Burn { acceleration, .. } | Operation::GravCompOff { acceleration, .. } = operation {
        if acceleration.magnitude() > limit + MAX_ACCEL_WIGGLE_ROOM {
          *acceleration = renormalize(*acceleration, limit);
        }
      }
    }
  }

  /// Whether every burn in the plan is within `limit` m/s^2; if not, which
  /// burn is the first that is not, counting from one.
  ///
  /// # Errors
  /// The number of the first burn that asks too much.
  pub fn within_limit(&self, limit: f64) -> Result<(), usize> {
    self
      .0
      .iter()
      .position(|operation| !AccelPair(operation.acceleration(), 0).in_limits(limit))
      .map_or(Ok(()), |index| Err(index + 1))
  }

  /// Modify this plan by advancing time and adjusting it based on that time.
  /// i.e. the flight plan advances.
  /// Returns the portion of the plan that was advanced: what she does in
  /// those `time` seconds. A setting down takes no time and is not passed:
  /// the plan stops at it until it is done.
  ///
  /// # Arguments
  ///
  /// * `time` - The time to advance the plan.
  #[must_use]
  pub fn advance_time(&mut self, time: u64) -> Self {
    let mut left = time;
    let mut done = Vec::new();
    while left > 0 {
      let Some(next) = self.0.first() else {
        break;
      };
      if matches!(next, Operation::SetDown { .. }) {
        break;
      }
      let (taken, rest) = next.split(left);
      left -= taken.seconds().unwrap_or(0).min(left);
      done.push(taken);
      match rest {
        Some(rest) => self.0[0] = rest,
        None => {
          self.0.remove(0);
        }
      }
    }
    FlightPlan(done)
  }

  /// Each thing in the plan that takes time, as an acceleration and the
  /// seconds it is held: a fall is no acceleration, and one with no end is
  /// left out.
  pub fn iter(&self) -> impl Iterator<Item = AccelPair> + '_ {
    self
      .0
      .iter()
      .filter(|operation| !matches!(operation, Operation::SetDown { .. }))
      .filter_map(|operation| Some(AccelPair(operation.acceleration(), operation.seconds()?)))
  }
}

impl Default for ShipDesignTemplate {
  fn default() -> Self {
    ShipDesignTemplate {
      crew_skills: None,
      name: "Buccaneer".to_string(),
      displacement: 400,
      hull: 160,
      armor: 5,
      maneuver: 3,
      jump: 2,
      power: 300,
      fuel: 81,
      crew: 11,
      sensors: Sensors::Improved,
      stealth: None,
      countermeasures: None,
      computer: 5,
      streamlined: false,
      weapons: vec![
        Weapon::uniform(WeaponType::Pulse, WeaponMount::Turret, 2),
        Weapon::uniform(WeaponType::Pulse, WeaponMount::Turret, 2),
        Weapon::uniform(WeaponType::Sand, WeaponMount::Turret, 2),
        Weapon::uniform(WeaponType::Sand, WeaponMount::Turret, 2),
      ],
      screens: vec![],
      features: vec![],
      magazine: Magazine::default(),
      cost_mcr: None,
      software: vec![],
      computer_bis: false,
      computer_fib: false,
      radiation_shielding: false,
      drive_energy_efficient: 0,
      armoured_bulkheads: vec![],
      screen_energy_efficient: BTreeMap::new(),
      hull_configuration: None,
      frozen_watch: 0,
      tl: 15,
      role: None,
      source: None,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The power budget, against the figures in High Guard: basic systems are
  /// 20% of the hull, the drives 10% per point, sensors by grade, and each
  /// mount what its guns draw.
  #[test]
  fn a_ships_power_budget_adds_up() {
    // Executor's shape: 200 tons, Thrust 6, Advanced sensors, a particle
    // barbette and a mixed missile/sand turret.
    let design = Arc::new(ShipDesignTemplate {
      name: "HMS Executor".to_string(),
      displacement: 200,
      power: 260,
      maneuver: 6,
      jump: 2,
      sensors: Sensors::Advanced,
      weapons: vec![
        Weapon::single(WeaponType::Particle, WeaponMount::Barbette),
        Weapon {
          count: 1,
          armoured: false,
          mount: WeaponMount::Turret,
          guns: vec![
            Gun::new(WeaponType::Missile),
            Gun::new(WeaponType::Missile),
            Gun::new(WeaponType::Sand),
          ],
        },
      ],
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Executor".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);

    let draw = |ship: &Ship, system: PowerSystem| {
      ship
        .power_lines()
        .into_iter()
        .find(|line| line.system == system)
        .map(|line| line.draw)
    };
    assert_eq!(draw(&ship, PowerSystem::Basic), Some(40), "20% of 200 tons");
    assert_eq!(draw(&ship, PowerSystem::Sensors), Some(6), "advanced sensors");
    assert_eq!(draw(&ship, PowerSystem::Maneuver), Some(120), "10% per Thrust, six of them");
    assert_eq!(draw(&ship, PowerSystem::Jump), Some(40), "and 10% per jump number");
    assert_eq!(draw(&ship, PowerSystem::Weapon(0)), Some(15), "a particle barbette");
    assert_eq!(
      draw(&ship, PowerSystem::Weapon(1)),
      Some(1),
      "racks draw nothing; the turret draws 1"
    );

    // The jump drive only draws as the ship jumps, so it is not in the
    // running total.
    assert_eq!(ship.power_demand(), 40 + 6 + 120 + 15 + 1);
    assert_eq!(ship.power_spare(), Some(260 - 182));
    assert_eq!(ship.max_acceleration(), 6, "and there is power enough to fly");

    // Lose most of the plant and the drive is what suffers.
    ship.current_power = 150;
    assert!(ship.power_spare().is_none(), "150 cannot run all of it");
    assert_eq!(ship.max_acceleration(), 4, "the drive gets what is left: 88 of 200");

    // The engineer shuts the barbette down and gets some of it back.
    ship.set_online(PowerSystem::Weapon(0), false);
    assert_eq!(ship.max_acceleration(), 5);

    // Basic systems cannot be switched off, only turned down.
    ship.set_online(PowerSystem::Basic, false);
    assert_eq!(draw(&ship, PowerSystem::Basic), Some(40));
    ship.set_basic_power_halved(true);
    assert_eq!(draw(&ship, PowerSystem::Basic), Some(20), "half, in an emergency");
    assert_eq!(ship.max_acceleration(), 6);
  }

  /// A hologram projector starts off, and once switched on it is fed in full
  /// before the drive, which flies at the Thrust the rest buys.
  #[test]
  fn a_powered_feature_starts_off_and_is_fed_before_the_drive() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Harrier".to_string(),
      displacement: 200,
      power: 260,
      maneuver: 6,
      jump: 2,
      sensors: Sensors::Advanced,
      weapons: vec![],
      features: vec![ShipFeature {
        name: "Holographic hull".to_string(),
        power: 100,
        default_on: false,
        kind: Some(FeatureKind::HolographicHull),
      }],
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Harrier".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);

    assert!(!ship.is_online(PowerSystem::Feature(0)), "the projector is down at the dock");
    assert_eq!(ship.max_acceleration(), 6);

    // Bring it up: 40 for life support, 6 for the sensors and 100 for the
    // projector leave the drive 114 of its 120, which is Thrust 5.
    ship.set_online(PowerSystem::Feature(0), true);
    assert!(ship.is_powered(PowerSystem::Feature(0)));
    assert_eq!(ship.power_for_drive(), 114);
    assert_eq!(ship.max_acceleration(), 5);

    // Life support at half finds the drive the rest of its share.
    ship.set_basic_power_halved(true);
    assert!(ship.is_powered(PowerSystem::Feature(0)));
    assert_eq!(ship.max_acceleration(), 6);

    // A plant that cannot run the projector at all leaves its share to the
    // drive: 90 less 20 for life support and 6 for the sensors.
    ship.current_power = 90;
    assert!(!ship.is_powered(PowerSystem::Feature(0)));
    assert_eq!(ship.power_for_drive(), 64);
  }

  /// House rule: an ion hit spills a tenth of its damage into the computer,
  /// which is what gives a hardened computer something to resist.
  #[test]
  fn an_ion_hit_takes_bandwidth_as_well_as_power() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Harrier".to_string(),
      displacement: 200,
      power: 260,
      computer: 20,
      software: vec![
        Software::new(SoftwareKind::Evade, 1),
        Software::new(SoftwareKind::FireControl, 2),
      ],
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Executor".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    assert_eq!(ship.processing(), 20);
    assert_eq!(ship.running_level(SoftwareKind::Evade), Some(1));

    // 30 Power off the plant takes 3 Bandwidth with it, which is enough to
    // put one of the two programs out: 20 of capacity, 17 left, and Evade
    // and Fire Control want 20 between them.
    ship.apply_ion_damage(30, 1);
    assert_eq!(ship.processing(), 20, "nothing in the round of the hit");
    ship.turn_over_ion_losses();
    assert_eq!(ship.processing(), 17);
    assert_eq!(
      ship.running_level(SoftwareKind::FireControl),
      None,
      "the second program goes dark"
    );
    assert_eq!(ship.running_level(SoftwareKind::Evade), Some(1), "the first still fits");

    // It comes back with the Power, and the programs with it: what the crew
    // asked for is remembered.
    ship.turn_over_ion_losses();
    assert_eq!(ship.processing(), 20);
    assert_eq!(ship.running_level(SoftwareKind::FireControl), Some(2));
  }

  /// A hardened computer is what the suffix is for, under this house rule.
  #[test]
  fn a_hardened_computer_rides_out_an_ion_hit() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Hardened".to_string(),
      displacement: 200,
      power: 260,
      computer: 20,
      computer_fib: true,
      radiation_shielding: false,
      drive_energy_efficient: 0,
      armoured_bulkheads: vec![],
      screen_energy_efficient: BTreeMap::new(),
      hull_configuration: None,
      frozen_watch: 0,
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Bastion".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);

    ship.apply_ion_damage(60, 1);
    ship.turn_over_ion_losses();
    assert_eq!(ship.ion_power_loss, 60, "the plant still suffers");
    assert_eq!(ship.processing(), 20, "the computer does not");
  }

  /// A crew of one is the pilot, so the gunner listed for it is the pilot too,
  /// however the crew reaches the ship. A second seat, or a mount only a gunner
  /// can fire, leaves the crew as written.
  #[test]
  fn a_one_seat_crafts_pilot_is_her_gunner() {
    let crewed = |seats: u32, mounts: &[WeaponMount], crew: Option<&str>| {
      let design = Arc::new(ShipDesignTemplate {
        crew: seats,
        weapons: mounts
          .iter()
          .map(|mount| Weapon::single(WeaponType::Pulse, mount.clone()))
          .collect(),
        ..ShipDesignTemplate::default()
      });
      let crew: Option<Crew> = crew.map(|json| serde_json::from_str(json).unwrap());
      let built = Ship::new("Spear".to_string(), Vec3::zero(), Vec3::zero(), &design, crew.clone(), None);
      // As a scenario file gives it: the crew as written until the fixup.
      let mut loaded = Ship::new("Spear".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
      loaded.crew = crew;
      loaded.fixup_current_values();
      loaded.fixup_current_values();
      assert_eq!(built.get_crew(), loaded.get_crew(), "added and loaded alike");
      (built.get_crew().get_pilot_gunnery(), built.get_crew().gunners())
    };
    let (fixed, barbette) = (WeaponMount::FixedMount, WeaponMount::Barbette);
    let gunner = Some(r#"{"pilot":4,"gunnery":[2]}"#);

    assert_eq!(crewed(1, std::slice::from_ref(&fixed), gunner), (2, 0));
    assert_eq!(crewed(1, &[WeaponMount::Turret], gunner), (2, 0));
    let ace = Some(r#"{"pilot":4,"pilot_gunnery":3,"gunnery":[2]}"#);
    assert_eq!(crewed(1, std::slice::from_ref(&fixed), ace), (3, 0));
    assert_eq!(
      crewed(1, std::slice::from_ref(&fixed), None),
      (0, 0),
      "nor does an unwritten crew have a gunner"
    );
    assert_eq!(crewed(2, std::slice::from_ref(&fixed), gunner), (0, 1));
    assert_eq!(crewed(1, &[fixed, barbette], gunner), (0, 1));
  }

  /// Software has the same hole as the magazine did: a scenario states none,
  /// so the ship had nothing installed while the console showed the design's
  /// list -- a computer full of programs that refused to be switched on.
  #[test]
  fn a_loaded_ship_is_given_the_software_its_design_carries() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Harrier".to_string(),
      computer: 20,
      software: vec![
        Software::new(SoftwareKind::Manoeuvre, 0),
        Software::new(SoftwareKind::Evade, 1),
        Software::new(SoftwareKind::FireControl, 2),
        Software::new(SoftwareKind::JumpControl, 2),
      ],
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Executor".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);

    // What deserialization leaves behind.
    ship.software = vec![];
    ship.software_running = vec![];
    ship.fixup_current_values();

    assert_eq!(ship.software.len(), 4, "the design's programs are aboard");
    assert!(ship.has_software(SoftwareKind::Evade));
    // And what fits is running, so the computer is not idle on arrival.
    assert_eq!(ship.bandwidth_used(), 20);
    assert!(ship.set_software_running(Software::new(SoftwareKind::Evade, 1), false));
    assert!(ship.set_software_running(Software::new(SoftwareKind::JumpControl, 2), true));
  }

  /// A ship read from a scenario file carries no magazine on the wire, and
  /// serde fills zeros -- so without a fixup every scenario ship would put to
  /// sea with empty racks. HMS Executor reported exactly that on her first
  /// launch.
  #[test]
  fn a_loaded_ship_is_given_the_magazine_its_design_carries() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Harrier".to_string(),
      displacement: 200,
      weapons: vec![Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 1)],
      magazine: Magazine {
        missiles: 30,
        torpedoes: 0,
        sand: 0,
        rounds: 0,
        ..Magazine::default()
      },
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Executor".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    assert_eq!(ship.loaded(0).missiles, 12, "the rack is full");
    assert_eq!(ship.magazine.missiles, 18, "and the rest is in stores");

    // What deserialization leaves behind.
    ship.magazine = Magazine::default();
    ship.loaded = vec![];
    ship.fixup_current_values();
    assert_eq!(ship.loaded(0).missiles, 12, "the rack is full again");
    assert_eq!(ship.magazine.missiles, 18);

    // A ship whose mounts say what they hold is left alone, even with its
    // stores spent: only a missing load means "the file did not say".
    ship.loaded[0].missiles = 4;
    ship.magazine.missiles = 0;
    ship.fixup_current_values();
    assert_eq!(ship.loaded(0).missiles, 4, "a part-spent rack is not refilled");
    assert_eq!(ship.magazine.missiles, 0, "nor are spent stores");
  }

  /// A ship written before mounts held loads states its whole magazine and
  /// no loads. The mounts are filled from it, so it carries what it did.
  #[test]
  fn an_old_ship_fills_its_mounts_from_its_magazine() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Corvette".to_string(),
      displacement: 400,
      weapons: vec![
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 3),
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 3),
      ],
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Old".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    // As the old wire had it: 33 missiles left in the one shared pool.
    ship.loaded = vec![];
    ship.magazine = Magazine {
      missiles: 33,
      torpedoes: 0,
      sand: 0,
      rounds: 0,
      ..Magazine::default()
    };
    ship.fixup_current_values();
    assert_eq!(
      ship.loaded,
      vec![
        Magazine {
          missiles: 12,
          ..Magazine::default()
        };
        2
      ]
    );
    assert_eq!(ship.magazine.missiles, 9);
    assert_eq!(ship.aboard().missiles, 33, "nothing made or lost");

    // The same ship serialized and read back keeps its split.
    let json = serde_json::to_value(&ship).unwrap();
    assert_eq!(json["loaded"][0]["missiles"], 12);
    assert_eq!(json["magazine"]["missiles"], 9);
  }

  /// What each mount holds, from the books.
  #[test]
  fn a_mount_holds_the_books_load() {
    let rack = |racks| Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, racks);
    let caster = |casters| Weapon::uniform(WeaponType::Sand, WeaponMount::Turret, casters);
    // A turret's load, however many racks share it (HG p. 28, CRB p. 168).
    assert_eq!(mount_capacity(&rack(1), 200).missiles, 12);
    assert_eq!(mount_capacity(&rack(3), 200).missiles, 12);
    // Firmpoints hold four (HG pp. 28-29).
    assert_eq!(mount_capacity(&rack(1), 50).missiles, 4);
    assert_eq!(mount_capacity(&caster(1), 50).sand, 4);
    assert_eq!(mount_capacity(&caster(3), 400).sand, 20);
    let fixed = Weapon::single(WeaponType::Missile, WeaponMount::FixedMount);
    assert_eq!(mount_capacity(&fixed, 50).missiles, 4, "the heavy fighter's rack");
    // Barbettes and bays (HG pp. 31, 33-34).
    let barbette = |kind| Weapon::single(kind, WeaponMount::Barbette);
    assert_eq!(mount_capacity(&barbette(WeaponType::Missile), 1000).missiles, 25);
    assert_eq!(mount_capacity(&barbette(WeaponType::Torpedo), 70).torpedoes, 3);
    let bay = |size| Weapon::single(WeaponType::Missile, WeaponMount::Bay(size));
    assert_eq!(mount_capacity(&bay(BaySize::Small), 400).missiles, 144);
    assert_eq!(mount_capacity(&bay(BaySize::Medium), 400).missiles, 288);
    assert_eq!(mount_capacity(&bay(BaySize::Large), 400).missiles, 1440);
    let torpedo_bay = Weapon::single(WeaponType::Torpedo, WeaponMount::Bay(BaySize::Small));
    assert_eq!(mount_capacity(&torpedo_bay, 400).torpedoes, 36);
    // A mixed turret holds each kind's load; a battery all its mounts'.
    let mixed = Weapon {
      armoured: false,
      mount: WeaponMount::Turret,
      guns: vec![
        Gun::new(WeaponType::Missile),
        Gun::new(WeaponType::Sand),
        Gun::new(WeaponType::Beam),
      ],
      count: 1,
    };
    assert_eq!(
      mount_capacity(&mixed, 400),
      Magazine {
        missiles: 12,
        torpedoes: 0,
        sand: 20,
        rounds: 0,
        ..Magazine::default()
      }
    );
    assert_eq!(mount_capacity(&rack(3).times(4), 3000).missiles, 48);
    // Lasers hold nothing.
    assert!(mount_capacity(&Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 3), 400).is_empty());
  }

  /// A design that says nothing carries what it did before mounts held
  /// loads -- twelve a rack -- with the mounts filled first, so a triple
  /// rack's turret holds its twelve and two dozen wait in stores. A bay is
  /// given its twelve salvos.
  #[test]
  fn a_silent_design_keeps_its_total_and_fills_its_mounts() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Silent".to_string(),
      displacement: 400,
      weapons: vec![
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 3),
        Weapon::single(WeaponType::Missile, WeaponMount::Bay(BaySize::Small)),
      ],
      ..ShipDesignTemplate::default()
    });
    let ship = Ship::new("Silent".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    assert_eq!(ship.loaded(0).missiles, 12);
    assert_eq!(ship.loaded(1).missiles, 144);
    assert_eq!(ship.magazine.missiles, 24);
    assert_eq!(ship.aboard().missiles, 36 + 144);
  }

  /// A stated magazine smaller than the mounts hold fills them in order and
  /// leaves nothing in stores.
  #[test]
  fn a_short_magazine_fills_the_first_mounts() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Short".to_string(),
      displacement: 200,
      weapons: vec![
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 2),
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 1),
      ],
      magazine: Magazine {
        missiles: 16,
        torpedoes: 0,
        sand: 0,
        rounds: 0,
        ..Magazine::default()
      },
      ..ShipDesignTemplate::default()
    });
    let ship = Ship::new("Short".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    assert_eq!((ship.loaded(0).missiles, ship.loaded(1).missiles), (12, 4));
    assert!(ship.magazine.is_empty());
    assert!(!ship.can_reload(1, None), "nothing in stores to reload with");
  }

  /// A design that states its magazine keeps it; one that does not gets a
  /// load for what it is armed with.
  #[test]
  fn a_magazine_comes_from_the_design_or_from_the_armament() {
    let stated = ShipDesignTemplate {
      name: "Stated".to_string(),
      weapons: vec![Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 3)],
      magazine: Magazine {
        missiles: 240,
        torpedoes: 0,
        sand: 0,
        rounds: 0,
        ..Magazine::default()
      },
      ..ShipDesignTemplate::default()
    };
    assert_eq!(Magazine::for_design(&stated).missiles, 240, "the book's own figure");

    let silent = ShipDesignTemplate {
      name: "Silent".to_string(),
      weapons: vec![
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 3),
        Weapon::uniform(WeaponType::Sand, WeaponMount::Turret, 2),
        Weapon::single(WeaponType::Torpedo, WeaponMount::Barbette),
      ],
      ..ShipDesignTemplate::default()
    };
    let magazine = Magazine::for_design(&silent);
    assert_eq!(magazine.missiles, 36, "twelve a rack");
    assert_eq!(magazine.sand, 40, "twenty a caster");
    assert_eq!(magazine.torpedoes, 3, "three a launcher");
    // A battery carries for every mount.
    let battery = ShipDesignTemplate {
      name: "Battery".to_string(),
      weapons: vec![Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 3).times(4)],
      ..ShipDesignTemplate::default()
    };
    assert_eq!(Magazine::for_design(&battery).missiles, 144);
  }

  /// A ship armed with launchers her design's magazine says nothing about
  /// still starts with every mount full, and keeps the design's stores.
  #[test]
  fn a_rearmed_ship_starts_with_every_mount_loaded() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Stated".to_string(),
      displacement: 400,
      weapons: vec![Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 3)],
      magazine: Magazine {
        missiles: 240,
        ..Magazine::default()
      },
      ..ShipDesignTemplate::default()
    });
    let refit = vec![
      Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 3),
      Weapon::single(WeaponType::Torpedo, WeaponMount::Barbette),
      Weapon::uniform(WeaponType::Sand, WeaponMount::Turret, 3),
    ];
    let ship = Ship::new("Refit".to_string(), Vec3::zero(), Vec3::zero(), &design, None, Some(refit));
    for mount in 0..ship.weapons().len() {
      assert_eq!(ship.loaded(mount), ship.capacity(mount), "mount {mount}");
    }
    assert_eq!(ship.aboard().missiles, 240, "the stated missiles are not added to");
    assert_eq!(ship.magazine.missiles, 228);
  }

  /// Jump Control is what plots a jump: no software, no jump, whatever the
  /// drive is rated for.
  #[test]
  fn a_jump_needs_the_software_that_plots_it() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Harrier".to_string(),
      displacement: 200,
      jump: 2,
      fuel: 100,
      power: 400,
      computer: 20,
      software: vec![Software::new(SoftwareKind::JumpControl, 2)],
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Executor".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    ship.can_jump = true;
    assert!(ship.set_software_running(Software::new(SoftwareKind::JumpControl, 2), true));

    assert_eq!(ship.jump_range_available(), 2);
    assert!(ship.can_jump());

    // Shut the software down and the drive has nothing to follow.
    assert!(ship.set_software_running(Software::new(SoftwareKind::JumpControl, 2), false));
    assert_eq!(ship.jump_range_available(), 0);
    assert!(!ship.can_jump());
  }

  /// Bandwidth, not Power, is what limits a computer -- and a ship can own
  /// more software than it can run at once. HMS Executor is the case in
  /// point: Evade/1, Fire Control/2 and Jump Control/2 is 30 Bandwidth on a
  /// Computer/20, so she fights or she jumps.
  /// Anti-Hijack guards against nothing space combat brings, so it starts
  /// stopped and leaves its Bandwidth to the fight; it can still be started.
  #[test]
  fn anti_hijack_starts_stopped() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Cruiser".to_string(),
      displacement: 30_000,
      computer: 100,
      software: vec![
        Software::new(SoftwareKind::AntiHijack, 3),
        Software::new(SoftwareKind::PointDefence, 2),
      ],
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Valiant".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    assert_eq!(ship.running_level(SoftwareKind::AntiHijack), None);
    assert_eq!(ship.running_level(SoftwareKind::PointDefence), Some(2));
    assert!(ship.set_software_running(Software::new(SoftwareKind::AntiHijack, 3), true));
    assert_eq!(ship.running_level(SoftwareKind::AntiHijack), Some(3));
  }

  #[test]
  fn software_runs_within_bandwidth_not_beyond_it() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Harrier".to_string(),
      displacement: 200,
      computer: 20,
      software: vec![
        Software::new(SoftwareKind::Manoeuvre, 0),
        Software::new(SoftwareKind::Library, 0),
        Software::new(SoftwareKind::Evade, 1),
        Software::new(SoftwareKind::FireControl, 2),
        Software::new(SoftwareKind::JumpControl, 2),
      ],
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Executor".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);

    // She undocks running what fits, in the order the design lists it: Evade
    // and Fire Control fill the computer, and Jump Control is left out.
    assert_eq!(ship.bandwidth_used(), 20);
    assert_eq!(ship.running_level(SoftwareKind::Evade), Some(1));
    assert_eq!(ship.running_level(SoftwareKind::FireControl), Some(2));
    assert_eq!(ship.running_level(SoftwareKind::JumpControl), None);

    // Free software runs whatever else is on: there is no Bandwidth to free
    // by stopping it.
    assert!(ship.software_running.contains(&Software::new(SoftwareKind::Manoeuvre, 0)));

    // No room for the jump drive's software until something gives.
    assert!(!ship.set_software_running(Software::new(SoftwareKind::JumpControl, 2), true));
    assert!(ship.set_software_running(Software::new(SoftwareKind::FireControl, 2), false));
    assert!(ship.set_software_running(Software::new(SoftwareKind::JumpControl, 2), true));
    assert_eq!(ship.running_level(SoftwareKind::JumpControl), Some(2));

    // And nothing can run software the ship does not have aboard.
    assert!(!ship.set_software_running(Software::new(SoftwareKind::AutoRepair, 1), true));
  }

  /// A /bis computer is worth +5 for Jump Control alone, which is how the
  /// Type-S scout runs Jump Control/2 on a Processing 5 machine.
  #[test]
  fn a_bis_computer_counts_for_jump_control_only() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Scout/Courier".to_string(),
      displacement: 100,
      computer: 5,
      computer_bis: true,
      software: vec![
        Software::new(SoftwareKind::Library, 0),
        Software::new(SoftwareKind::JumpControl, 2),
      ],
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Dragon".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    // Jump Control starts stopped, as it does on every ship: jumping is a
    // deliberate act. The astrogator switches it on.
    assert!(ship.set_software_running(Software::new(SoftwareKind::JumpControl, 2), true));

    assert_eq!(ship.processing(), 5);
    // Jump Control/2 is 10 Bandwidth, and costs this ship five.
    assert_eq!(ship.bandwidth_cost(Software::new(SoftwareKind::JumpControl, 2)), 5);
    assert_eq!(
      ship.running_level(SoftwareKind::JumpControl),
      Some(2),
      "10 Bandwidth on a /bis 5"
    );

    // The same 10 Bandwidth spent on anything else does not fit: the bonus
    // is Jump Control's alone.
    ship.software.push(Software::new(SoftwareKind::Evade, 1));
    assert_eq!(ship.bandwidth_cost(Software::new(SoftwareKind::Evade, 1)), 10);
    assert!(!ship.set_software_running(Software::new(SoftwareKind::Evade, 1), true));
  }

  /// Jump fuel is a tenth of the ship's *tonnage* per jump number. A
  /// Scout/Courier is 100 tons with 40 hull points, so its jump-2 costs 20
  /// tons of fuel -- not the 4 that reading hull points would give.
  #[test]
  fn jump_fuel_is_a_tenth_of_the_tonnage_per_jump_number() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Scout/Courier".to_string(),
      displacement: 100,
      hull: 40,
      jump: 2,
      fuel: 23,
      power: 60,
      computer: 5,
      computer_bis: true,
      software: vec![Software::new(SoftwareKind::JumpControl, 2)],
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Dragon".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    ship.set_software_running(Software::new(SoftwareKind::JumpControl, 2), true);

    assert_eq!(ship.fuel_per_jump_number(), 10);
    assert_eq!(ship.fuel_for_full_jump(), 20);
    assert_eq!(ship.jump_range_available(), 2, "23 tons is enough for a jump-2");

    // Enough for one jump number but not two: the ship still jumps, less far.
    ship.current_fuel = 19;
    assert_eq!(ship.jump_range_available(), 1);

    ship.current_fuel = 9;
    assert_eq!(ship.jump_range_available(), 0, "not enough for a jump-1");

    // A damaged drive caps the range whatever the tanks hold.
    ship.current_fuel = 23;
    ship.current_jump = 1;
    assert_eq!(ship.jump_range_available(), 1);
  }

  /// A plant that cannot feed everything feeds what it can, in order, and the
  /// drive takes what is left -- which is the one system that does something
  /// useful with a partial share.
  #[test]
  fn a_damaged_plant_browns_out_what_it_cannot_feed() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Executor".to_string(),
      displacement: 200,
      power: 260,
      maneuver: 6,
      jump: 2,
      sensors: Sensors::Advanced,
      weapons: vec![Weapon::single(WeaponType::Particle, WeaponMount::Barbette)],
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Executor".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);

    // Healthy: everything runs, and there is room for the jump drive too.
    assert!(ship.sensors_powered());
    assert!(ship.weapon_powered(0));
    assert_eq!(ship.max_acceleration(), 6);
    assert!(ship.jump_powered());

    // A plant at 100 runs basic systems (40), sensors (6) and the barbette
    // (15), leaving 39 for a drive that wants 120: a tenth of the hull buys
    // one Thrust, so 39 buys one.
    ship.current_power = 100;
    assert!(ship.sensors_powered());
    assert!(ship.weapon_powered(0));
    assert_eq!(ship.max_acceleration(), 1);
    assert!(!ship.jump_powered(), "nothing like enough left to jump");

    // Switching the barbette off hands its share to the drive.
    ship.set_online(PowerSystem::Weapon(0), false);
    assert!(!ship.weapon_powered(0), "and it cannot fire while it is off");
    assert_eq!(ship.max_acceleration(), 2);

    // At 40 there is nothing for anything but life support.
    ship.current_power = 40;
    assert!(!ship.sensors_powered());
    assert_eq!(ship.max_acceleration(), 0);

    // Half power on basic systems frees twenty, which the sensors take first.
    ship.set_basic_power_halved(true);
    assert!(ship.sensors_powered());
    assert_eq!(ship.max_acceleration(), 0, "but not enough for a tenth of the hull");
  }

  /// The pilot's Evade order stands between rounds; only the allowance is
  /// spent. It used to be the same number, so a pilot who dodged two attacks
  /// silently stopped dodging from then on.
  #[test]
  fn a_dodge_order_survives_the_round_it_is_spent_in() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Executor".to_string(),
      maneuver: 6,
      power: 300,
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Executor".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    ship.set_pilot_actions(Some(2), None).expect("a 6G hull can spare 2G");

    ship.decrement_dodge_thrust();
    assert_eq!(ship.get_dodge_thrust(), 1, "one attack dodged, one left");
    ship.decrement_dodge_thrust();
    assert_eq!(ship.get_dodge_thrust(), 0, "the round's allowance is spent");

    ship.reset_temporary_bonuses();
    assert_eq!(ship.get_dodge_thrust(), 2, "and it comes back next round");
  }
  use crate::crew::Skills;
  use cgmath::assert_ulps_eq;

  struct ShipTemplateRestoreGuard(ShipTemplateTable);

  impl Drop for ShipTemplateRestoreGuard {
    fn drop(&mut self) {
      replace_ship_templates(self.0.clone());
    }
  }

  /// Scratch directory for the design-loader tests. The caller removes it.
  fn make_design_scratch_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .expect("clock before epoch")
      .as_nanos();
    let dir = std::env::temp_dir().join(format!("callisto_designs_{tag}_{nanos}"));
    std::fs::create_dir_all(&dir).expect("unable to create scratch dir");
    dir
  }

  fn minimal_design_json(name: &str) -> String {
    format!(
      r#"{{"name":"{name}","displacement":100,"hull":40,"armor":0,"maneuver":1,"jump":1,
          "power":50,"fuel":10,"crew":4,"sensors":"Civilian","computer":5,
          "weapons":[{{"kind":"Beam","mount":{{"Turret":1}}}}],"tl":12}}"#
    )
  }

  /// The loader reads files with bounded concurrency
  /// ([`MAX_CONCURRENT_DIR_FILE_READS`]) rather than firing them all at once.
  /// Bounding must not lose files: with more designs than the limit, every one
  /// still has to come back. Results also arrive out of completion order, so
  /// this pins that the table is keyed by design name, not by position.
  #[test_log::test(tokio::test)]
  async fn test_load_ship_templates_reads_more_files_than_the_concurrency_limit() {
    let dir = make_design_scratch_dir("bounded");
    let count = MAX_CONCURRENT_DIR_FILE_READS * 3 + 1;
    for i in 0..count {
      std::fs::write(
        dir.join(format!("design_{i}.json")),
        minimal_design_json(&format!("Design {i}")),
      )
      .expect("unable to write design file");
    }

    let table = load_ship_templates_from_dir(dir.to_str().expect("non-utf8 scratch path"))
      .await
      .expect("loading a directory of valid designs must succeed");

    assert_eq!(table.len(), count, "Every design must survive the bounded fan-out");
    for i in 0..count {
      assert!(table.contains_key(&format!("Design {i}")), "Missing design {i}");
    }

    std::fs::remove_dir_all(&dir).ok();
  }

  /// Bounding the fan-out must not change the error policy: a single malformed
  /// file is logged and skipped, and the rest of the directory still loads.
  #[test_log::test(tokio::test)]
  async fn test_load_ship_templates_skips_unparseable_files() {
    let dir = make_design_scratch_dir("parse_error");
    for i in 0..MAX_CONCURRENT_DIR_FILE_READS + 2 {
      std::fs::write(
        dir.join(format!("design_{i}.json")),
        minimal_design_json(&format!("Design {i}")),
      )
      .expect("unable to write design file");
    }
    std::fs::write(dir.join("broken.json"), b"{ not json").expect("unable to write broken file");

    let table = load_ship_templates_from_dir(dir.to_str().expect("non-utf8 scratch path"))
      .await
      .expect("a single malformed file must not fail the whole load");

    assert_eq!(
      table.len(),
      MAX_CONCURRENT_DIR_FILE_READS + 2,
      "Only the broken file may be dropped"
    );

    std::fs::remove_dir_all(&dir).ok();
  }

  #[test_log::test(tokio::test)]
  async fn test_replacing_global_templates_does_not_mutate_existing_ship_designs() {
    // Held for the whole test: it installs its own global registry and asserts
    // on it further down, so no other test may re-seed SHIP_TEMPLATES in the
    // meantime. Declared before the restore guard so the guard runs first.
    let templates_lock = lock_ship_templates_for_test().await;
    config_test_ship_templates_locked(&templates_lock).await;

    let previous_templates = get_ship_templates_snapshot();
    let _restore_guard = ShipTemplateRestoreGuard(previous_templates.as_ref().clone());

    let original_template = Arc::new(ShipDesignTemplate {
      name: "Test Design".to_string(),
      displacement: 100,
      hull: 10,
      armor: 2,
      maneuver: 1,
      jump: 1,
      power: 25,
      fuel: 10,
      crew: 4,
      sensors: Sensors::Basic,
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
      screen_energy_efficient: BTreeMap::new(),
      hull_configuration: None,
      frozen_watch: 0,
      tl: 10,
      role: None,
      source: None,
      cost_mcr: None,
    });
    let mut templates = previous_templates.as_ref().clone();
    templates.insert("Test Design".to_string(), original_template.clone());
    replace_ship_templates(templates);

    let ship = Ship::new(
      "Snapshot Test Ship".to_string(),
      Vec3::zero(),
      Vec3::zero(),
      &get_ship_template("Test Design").unwrap(),
      None,
      None,
    );

    let mut updated_template = (*original_template).clone();
    updated_template.power = 99;
    let mut updated_templates = previous_templates.as_ref().clone();
    updated_templates.insert("Test Design".to_string(), Arc::new(updated_template));
    replace_ship_templates(updated_templates);

    assert_eq!(ship.design.power, 25);
    assert_eq!(get_ship_template("Test Design").unwrap().power, 99);
  }

  #[test_log::test]
  fn test_ship_setters_and_getters() {
    let initial_position = Vec3::new(0.0, 0.0, 0.0);
    let initial_velocity = Vec3::new(1.0, 1.0, 1.0);

    let mut ship = Ship::new(
      "TestShip".to_string(),
      initial_position,
      initial_velocity,
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );

    // Test initial values
    assert_eq!(ship.get_name(), "TestShip");
    assert_eq!(ship.get_position(), initial_position);
    assert_eq!(ship.get_velocity(), initial_velocity);

    // Test setters
    let new_name = "UpdatedShip".to_string();
    let new_position = Vec3::new(10.0, 20.0, 30.0);
    let new_velocity = Vec3::new(2.0, 3.0, 4.0);
    let new_plan = FlightPlan::acceleration(Vec3::new(1.0, 1.0, 1.0));

    ship.set_name(new_name.clone());
    ship.set_position(new_position);
    ship.set_velocity(new_velocity);
    assert!(ship.set_flight_plan(&new_plan).is_ok());

    // Test updated values
    assert_eq!(ship.get_name(), new_name);
    assert_eq!(ship.get_position(), new_position);
    assert_eq!(ship.get_velocity(), new_velocity);
    assert_eq!(ship.plan, new_plan);

    // Test hull and structure
    assert_eq!(ship.current_hull, 160); // 2 * usp.hull (3 for '3' in the USP)

    // Test invalid flight plan
    let invalid_plan = FlightPlan::acceleration(Vec3::new(100.0, 100.0, 100.0)); // Assuming this exceeds max acceleration
    assert!(ship.set_flight_plan(&invalid_plan).is_err());
    assert_eq!(ship.plan, new_plan); // Plan should not have changed
  }
  #[test_log::test]
  fn test_flight_plan_set_first_and_second() {
    let mut flight_plan = FlightPlan::default();

    // Test set_first
    let accel1 = Vec3::new(1.0, 2.0, 3.0);
    let time1 = 5000;
    flight_plan.set_first(accel1, time1);

    assert_eq!(flight_plan.first().0, accel1);
    assert_eq!(flight_plan.first().1, time1);
    assert_eq!(flight_plan.second(), None);

    // Test set_second
    let accel2 = Vec3::new(-2.0, -1.0, 0.0);
    let time2 = 3000;
    flight_plan.set_second(accel2, time2);

    assert_eq!(flight_plan.first().0, accel1);
    assert_eq!(flight_plan.first().1, time1);
    assert_eq!(flight_plan.second(), Some(AccelPair(accel2, time2)));

    // Test overwriting first acceleration
    let new_accel1 = Vec3::new(4.0, 5.0, 6.0) * G;
    let new_time1 = 2000;
    flight_plan.set_first(new_accel1, new_time1);

    assert_eq!(flight_plan.first().0, new_accel1);
    assert_eq!(flight_plan.first().1, new_time1);
    assert_eq!(flight_plan.second(), None);

    // Test overwriting second acceleration
    flight_plan.set_second(accel2, time2);
    let new_accel2 = Vec3::new(-3.0, -4.0, -5.0) * G;
    let new_time2 = 4000;
    flight_plan.set_second(new_accel2, new_time2);

    assert_eq!(flight_plan.first().0, new_accel1);
    assert_eq!(flight_plan.first().1, new_time1);
    assert_eq!(flight_plan.second(), Some(AccelPair(new_accel2, new_time2)));
  }

  #[test_log::test]
  fn test_flight_plan_ensure_thrust_limit() {
    let mut flight_plan = FlightPlan::default();

    // Test case 1: Acceleration within limit
    let accel1 = Vec3::new(3.0, 4.0, 0.0) * G; // magnitude 5
    let time1 = 5000;
    flight_plan.set_first(accel1, time1);
    flight_plan.set_second(Vec3::new(1.0, 2.0, 2.0) * G, 3000); // magnitude 3

    flight_plan.ensure_thrust_limit(6.0 * G);

    assert_ulps_eq!(flight_plan.first().0, accel1);
    assert_eq!(flight_plan.first().1, time1);
    assert_ulps_eq!(flight_plan.second().unwrap().0, Vec3::new(1.0, 2.0, 2.0) * G);
    assert_eq!(flight_plan.second().unwrap().1, 3000);

    // Test case 2: First acceleration exceeds limit
    let accel2 = Vec3::new(6.0, 8.0, 0.0) * G; // magnitude 10
    flight_plan.set_first(accel2, time1);
    flight_plan.set_second(Vec3::new(1.0, 2.0, 2.0) * G, 3000); // magnitude 3

    flight_plan.ensure_thrust_limit(6.0 * G);

    let expected_accel2 = accel2.normalize() * 6.0 * G;
    assert_ulps_eq!(flight_plan.first().0, expected_accel2);
    assert_eq!(flight_plan.first().1, time1);
    assert_ulps_eq!(flight_plan.second().unwrap().0, Vec3::new(1.0, 2.0, 2.0) * G);
    assert_eq!(flight_plan.second().unwrap().1, 3000);

    // Test case 3: Second acceleration exceeds limit
    flight_plan.set_second(Vec3::new(4.0, 4.0, 4.0) * G, 2000); // magnitude ~6.93G

    flight_plan.ensure_thrust_limit(6.0 * G);

    assert_ulps_eq!(flight_plan.first().0, expected_accel2);
    assert_eq!(flight_plan.first().1, time1);
    let expected_accel3 = Vec3::new(4.0, 4.0, 4.0).normalize() * 6.0 * G;
    assert_ulps_eq!(flight_plan.second().unwrap().0, expected_accel3);
    assert_eq!(flight_plan.second().unwrap().1, 2000);

    // Test case 4: Both accelerations exceed limit
    flight_plan.set_first(Vec3::new(10.0, 0.0, 0.0) * G, 1000);
    flight_plan.set_second(Vec3::new(0.0, 8.0, 6.0) * G, 1500);

    flight_plan.ensure_thrust_limit(4.0 * G);

    assert_ulps_eq!(flight_plan.first().0, Vec3::new(4.0, 0.0, 0.0) * G);
    assert_eq!(flight_plan.first().1, 1000);
    assert_ulps_eq!(flight_plan.second().unwrap().0, Vec3::new(0.0, 3.2, 2.4) * G);
    assert_eq!(flight_plan.second().unwrap().1, 1500);
  }

  /// A plan of held burns is read and written as it always was, so files
  /// and messages from before plans could hold more still work.
  #[test_log::test]
  fn a_plan_of_held_burns_is_read_and_written_as_it_always_was() {
    let (east, north) = (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0));
    let one: FlightPlan = serde_json::from_str("[[[1.0,0.0,0.0],100]]").unwrap();
    assert_eq!(one, FlightPlan::new((east, 100).into(), None));
    // A missing second burn was once written as a null.
    let with_null: FlightPlan = serde_json::from_str("[[[1.0,0.0,0.0],100],null]").unwrap();
    assert_eq!(with_null, one);
    let written = "[[[1.0,0.0,0.0],100],[[0.0,1.0,0.0],50]]";
    let two: FlightPlan = serde_json::from_str(written).unwrap();
    assert_eq!(two, FlightPlan::new((east, 100).into(), Some((north, 50).into())));
    assert_eq!(serde_json::to_string(&two).unwrap(), written);
    // A plan with nothing in it is written as a burn of nothing for no time.
    assert_eq!(serde_json::to_string(&FlightPlan::of([])).unwrap(), "[[[0.0,0.0,0.0],0]]");
  }

  /// The operations a plan could not hold before are written by name.
  #[test_log::test]
  fn a_plan_holds_burns_with_grav_comp_off_an_idle_drive_and_a_setting_down() {
    let plan = FlightPlan::of([
      Operation::Burn {
        acceleration: Vec3::new(1.0, 0.0, 0.0),
        seconds: 10,
      },
      Operation::GravCompOff {
        acceleration: Vec3::new(0.0, 1.0, 0.0),
        seconds: Some(5),
      },
      Operation::drive_idle(Some(60)),
      Operation::SetDown {
        body: "World".to_string(),
      },
    ]);
    let written = serde_json::to_string(&plan).unwrap();
    assert_eq!(
      written,
      r#"[[[1.0,0.0,0.0],10],{"GravCompOff":{"acceleration":[0.0,1.0,0.0],"seconds":5}},{"GravCompOff":{"acceleration":[0.0,0.0,0.0],"seconds":60}},{"SetDown":{"body":"World"}}]"#
    );
    assert_eq!(serde_json::from_str::<FlightPlan>(&written).unwrap(), plan);
    assert_eq!(plan.lands_on(), Some("World"));
    assert_eq!(plan.duration(), 75);
    // One with no end is written with no time.
    let orbiting = FlightPlan::of([Operation::drive_idle(None)]);
    let idle = r#"[{"GravCompOff":{"acceleration":[0.0,0.0,0.0]}}]"#;
    assert_eq!(serde_json::to_string(&orbiting).unwrap(), idle);
    assert_eq!(serde_json::from_str::<FlightPlan>(idle).unwrap(), orbiting);
    // Falling is doing something: only burns of nothing with grav-comp on
    // are an empty plan.
    assert!(!orbiting.empty() && orbiting.grav_comp_off());
    assert!(FlightPlan::default().empty() && !FlightPlan::default().grav_comp_off());
  }

  /// A plan is flown a turn at a time: each turn takes what the plan has
  /// her do in it, a fall with no end goes on for ever, and the plan stops
  /// at a setting down until that is done.
  #[test_log::test]
  fn a_plan_of_many_operations_advances_a_turn_at_a_time() {
    let kick = |seconds| Operation::GravCompOff {
      acceleration: Vec3::new(0.0, 0.0, G),
      seconds: Some(seconds),
    };
    let fall = |seconds| Operation::drive_idle(Some(seconds));
    let for_ever = Operation::drive_idle(None);
    // Things that follow on from one another are written as one.
    let mut plan = FlightPlan::of([kick(60), kick(40), fall(500), kick(50), for_ever.clone()]);
    assert_eq!(plan.operations().len(), 4);
    assert_eq!(plan.advance_time(360).operations(), [kick(100), fall(260)]);
    assert_eq!(plan.advance_time(360).operations(), [fall(240), kick(50), fall(70)]);
    assert_eq!(plan.operations(), std::slice::from_ref(&for_ever));
    assert_eq!(plan.advance_time(360).operations(), [fall(360)]);
    assert_eq!(plan.operations(), [for_ever]);

    let down = Operation::SetDown {
      body: "World".to_string(),
    };
    let mut landing = FlightPlan::of([Operation::Burn {
      acceleration: Vec3::new(0.0, 0.0, G),
      seconds: 100,
    }]);
    landing.push(down.clone());
    assert_eq!(landing.advance_time(360).operations().len(), 1);
    assert_eq!(landing.setting_down(), Some("World"));
    assert_eq!(landing.advance_time(360).operations(), []);
    assert_eq!(landing.operations(), [down]);
  }

  #[test_log::test]
  fn test_flight_plan_advance_time() {
    let mut flight_plan = FlightPlan::default();
    let accel1 = Vec3::new(1.0, 2.0, 3.0) * G;
    let time1 = 5000;
    let accel2 = Vec3::new(-2.0, -1.0, 0.0) * G;
    let time2 = 3000;
    flight_plan.set_first(accel1, time1);
    flight_plan.set_second(accel2, time2);

    // Test case 1: Advance time less than first duration
    let result = flight_plan.advance_time(2000);
    assert_eq!(result.first().0, accel1);
    assert_eq!(result.first().1, 2000);
    assert_eq!(result.second(), None);
    assert_eq!(flight_plan.first().0, accel1);
    assert_eq!(flight_plan.first().1, 3000);
    assert_eq!(flight_plan.second(), Some(AccelPair(accel2, time2)));

    // Test case 2: Advance time equal to remaining first duration
    let result = flight_plan.advance_time(3000);
    assert_eq!(result.first().0, accel1);
    assert_eq!(result.first().1, 3000);
    assert_eq!(result.second(), None);
    assert_eq!(flight_plan.first().0, accel2);
    assert_eq!(flight_plan.first().1, time2);
    assert_eq!(flight_plan.second(), None);

    // Reset flight plan for next test
    flight_plan.set_first(accel1, time1);
    flight_plan.set_second(accel2, time2);

    // Test case 3: Advance time more than first duration but less than total duration
    let result = flight_plan.advance_time(6000);
    assert_eq!(result.first().0, accel1);
    assert_eq!(result.first().1, time1);
    assert_eq!(result.second(), Some(AccelPair(accel2, 1000)));
    assert_eq!(flight_plan.first().0, accel2);
    assert_eq!(flight_plan.first().1, 2000);
    assert_eq!(flight_plan.second(), None);

    // Test case 4: Advance time more than total duration
    let result = flight_plan.advance_time(3000);
    assert_eq!(result.first().0, accel2);
    assert_eq!(result.first().1, 2000);
    assert_eq!(result.second(), None);
    assert_eq!(flight_plan.first().0, Vec3::zero());
    assert_eq!(flight_plan.first().1, 0);
    assert_eq!(flight_plan.second(), None);
  }

  #[test_log::test]
  fn test_ship_set_flight_plan() {
    let initial_position = Vec3::new(0.0, 0.0, 0.0);
    let initial_velocity = Vec3::new(1.0, 1.0, 1.0);

    let mut ship = Ship::new(
      "TestShip".to_string(),
      initial_position,
      initial_velocity,
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );

    // Test case 1: Set a valid flight plan
    let valid_plan = FlightPlan::new(
      AccelPair(Vec3::new(2.0, 2.0, 1.0), 5000),
      Some(AccelPair(Vec3::new(-1.0, -1.0, -1.0), 3000)),
    );
    assert!(ship.set_flight_plan(&valid_plan).is_ok());
    assert_eq!(ship.plan, valid_plan);

    // Test case 2: Set a flight plan with acceleration exceeding ship's capabilities
    let invalid_plan = FlightPlan::new(AccelPair(Vec3::new(100.0, 100.0, 100.0), 5000), None);
    assert!(ship.set_flight_plan(&invalid_plan).is_err());
    assert_eq!(ship.plan, valid_plan); // Plan should not have changed

    // Test case 3: Set a flight plan with only one acceleration
    let single_accel_plan = FlightPlan::new(AccelPair(Vec3::new(2.0, 2.0, 1.0), 4000), None);
    assert!(ship.set_flight_plan(&single_accel_plan).is_ok());
    assert_eq!(ship.plan, single_accel_plan);

    // Test case 4: Set a flight plan with zero acceleration
    let zero_accel_plan = FlightPlan::new(AccelPair(Vec3::zero(), 5000), Some(AccelPair(Vec3::zero(), 3000)));
    assert!(ship.set_flight_plan(&zero_accel_plan).is_ok());
    assert_eq!(ship.plan, zero_accel_plan);

    // Test case 5: Set a flight plan with acceleration at the ship's limit
    let max_accel = f64::from(ship.max_acceleration()) * G;
    let max_accel_plan = FlightPlan::new(
      AccelPair(Vec3::new(max_accel, 0.0, 0.0), 5000),
      Some(AccelPair(Vec3::new(0.0, max_accel, 0.0), 3000)),
    );
    assert!(
      ship.set_flight_plan(&max_accel_plan).is_ok(),
      "Setting flight plan to {max_accel_plan:?} failed."
    );
    assert_eq!(ship.plan, max_accel_plan);

    // Test case 6: Set a flight plan with a second acceleration exceeding ship's capabilities
    let invalid_plan2 = FlightPlan::new(
      AccelPair(Vec3::new(2.0, 2.0, 0.0), 5000),
      Some(AccelPair(Vec3::new(100.0, 100.0, 100.0), 3000)),
    );
    assert!(ship.set_flight_plan(&invalid_plan2).is_err());
    assert_eq!(ship.plan, max_accel_plan); // Plan should not have changed
  }

  #[test_log::test]
  fn test_ship_ordering() {
    let ship1 = Ship::new(
      "ship1".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );
    let ship2 = Ship::new(
      "ship2".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );
    assert!(ship1 < ship2);
    assert!(ship2 > ship1);
    assert!(ship1 <= ship2);
    assert!(ship2 >= ship1);
    assert_ne!(ship1, ship2);
  }

  #[test_log::test]
  fn test_flight_plan_iterator() {
    // Test case 1: FlightPlan with two accelerations
    let accel1 = Vec3::new(1.0, 2.0, 3.0);
    let time1 = 5000;
    let accel2 = Vec3::new(-2.0, -1.0, 0.0);
    let time2 = 3000;
    let flight_plan = FlightPlan::new(AccelPair(accel1, time1), Some(AccelPair(accel2, time2)));

    let mut iter = flight_plan.iter();
    assert_eq!(iter.next(), Some(AccelPair(accel1, time1)));
    assert_eq!(iter.next(), Some(AccelPair(accel2, time2)));
    assert_eq!(iter.next(), None);

    // Test case 2: FlightPlan with only one acceleration
    let flight_plan = FlightPlan::new(AccelPair(accel1, time1), None);

    let mut iter = flight_plan.iter();
    assert_eq!(iter.next(), Some(AccelPair(accel1, time1)));
    assert_eq!(iter.next(), None);

    // Test case 3: Empty FlightPlan
    let flight_plan = FlightPlan::default();

    let mut iter = flight_plan.iter();
    assert_eq!(iter.next(), Some(AccelPair(Vec3::zero(), DEFAULT_ACCEL_DURATION)));
    assert_eq!(iter.next(), None);

    // Test case 4: FlightPlan with zero acceleration
    let zero_accel = Vec3::zero();
    let flight_plan = FlightPlan::new(AccelPair(zero_accel, time1), Some(AccelPair(zero_accel, time2)));

    let mut iter = flight_plan.iter();
    assert_eq!(iter.next(), Some(AccelPair(zero_accel, time1)));
    assert_eq!(iter.next(), Some(AccelPair(zero_accel, time2)));
    assert_eq!(iter.next(), None);

    // Test case 5: Using a for loop with the iterator
    let flight_plan = FlightPlan::new(AccelPair(accel1, time1), Some(AccelPair(accel2, time2)));

    let mut count = 0;
    for (index, accel_pair) in flight_plan.iter().enumerate() {
      match index {
        0 => assert_eq!(accel_pair, AccelPair(accel1, time1)),
        1 => assert_eq!(accel_pair, AccelPair(accel2, time2)),
        _ => panic!("Unexpected iteration"),
      }
      count += 1;
    }
    assert_eq!(count, 2);
  }

  #[test_log::test]
  fn test_set_agility_thrust() {
    let mut ship = Ship::new(
      "TestShip".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );

    // Test setting a valid agility thrust
    assert!(ship.set_pilot_actions(Some(1), None).is_ok());
    assert_eq!(ship.get_dodge_thrust(), 1);

    // Test setting agility thrust to 0
    assert!(ship.set_pilot_actions(Some(0), None).is_ok());
    assert_eq!(ship.get_dodge_thrust(), 0);

    // Test setting agility thrust to max acceleration
    assert!(ship.set_pilot_actions(Some(3), None).is_ok());
    assert_eq!(ship.get_dodge_thrust(), 3);

    // Test setting agility thrust above max acceleration
    let result = ship.set_pilot_actions(Some(11), None);
    assert!(result.is_err());
    assert_eq!(ship.get_dodge_thrust(), 3); // Should remain unchanged

    // Test that the error returned is of type InvalidAgilityError
    assert!(matches!(result, Err(InvalidThrustError(_))));
    let err = result.unwrap_err();
    assert!(err.source().is_none());
    assert!(format!("{err}").contains("Invalid thrust attempted:"));

    // Test resetting agility
    ship.reset_pilot_actions();
    assert_eq!(ship.get_dodge_thrust(), 0);
  }

  /// A drive knocked out under a standing dodge takes the dodge with it, and
  /// asking for the old dodge again is refused without bringing it back.
  #[test_log::test]
  fn a_dead_drive_takes_the_dodge_with_it() {
    let mut ship = Ship::new(
      "TestShip".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );
    ship.set_pilot_actions(Some(1), Some(true)).unwrap();
    ship.current_maneuver = 1;
    assert!(ship.fit_pilot_reserve(), "a 1 G drive cannot hold a dodge and an assist");
    assert_eq!(
      (ship.get_dodge_thrust(), ship.assist_gunners),
      (1, false),
      "the dodge is kept first"
    );

    ship.current_maneuver = 0;
    assert!(ship.set_pilot_actions(Some(1), None).is_err());
    assert_eq!(ship.get_dodge_thrust(), 0, "the refusal leaves no dodge she cannot power");
    assert!(!ship.fit_pilot_reserve(), "nothing left to cut");
  }

  #[test_log::test]
  fn test_get_crew() {
    let ship = Ship::new(
      "TestShip".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &Arc::new(ShipDesignTemplate::default()),
      Some(Crew::new()),
      None,
    );

    // Test get_crew
    let crew = ship.get_crew();
    assert_eq!(crew.get_pilot(), 0);
    assert_eq!(crew.get_engineering_jump(), 0);
    assert_eq!(crew.get_engineering_power(), 0);
    assert_eq!(crew.get_engineering_maneuver(), 0);
    assert_eq!(crew.get_sensors(), 0);
    assert_eq!(crew.get_gunnery(0), 0);
  }

  #[test_log::test]
  fn test_get_crew_mut() {
    let mut ship = Ship::new(
      "TestShip".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &Arc::new(ShipDesignTemplate::default()),
      Some(Crew::new()),
      None,
    );

    // Test get_crew_mut
    {
      let crew_mut = ship.get_crew_mut();
      crew_mut.set_skill(Skills::Pilot, 3);
      crew_mut.set_skill(Skills::EngineeringJump, 2);
      crew_mut.set_skill(Skills::EngineeringPower, 1);
      crew_mut.set_skill(Skills::EngineeringManeuver, 4);
      crew_mut.set_skill(Skills::Sensors, 5);
      crew_mut.add_gunnery(2);
    }

    // Verify changes
    let crew = ship.get_crew();
    assert_eq!(crew.get_pilot(), 3);
    assert_eq!(crew.get_engineering_jump(), 2);
    assert_eq!(crew.get_engineering_power(), 1);
    assert_eq!(crew.get_engineering_maneuver(), 4);
    assert_eq!(crew.get_sensors(), 5);
    assert_eq!(crew.get_gunnery(0), 2);
  }

  #[test_log::test]
  fn test_weapon_ordering() {
    // Create test weapons with different mounts and types
    let large_bay_beam = Weapon::single(WeaponType::Beam, WeaponMount::Bay(BaySize::Large));
    let large_bay_pulse = Weapon::single(WeaponType::Pulse, WeaponMount::Bay(BaySize::Large));
    let medium_bay = Weapon::single(WeaponType::Beam, WeaponMount::Bay(BaySize::Medium));

    let medium_bay_missile = Weapon::single(WeaponType::Missile, WeaponMount::Bay(BaySize::Medium));

    let small_bay = Weapon::single(WeaponType::Beam, WeaponMount::Bay(BaySize::Small));

    let small_bay_pulse = Weapon::single(WeaponType::Pulse, WeaponMount::Bay(BaySize::Small));

    let barbette = Weapon::single(WeaponType::Beam, WeaponMount::Barbette);
    let turret = Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 2);
    let turret_pulse = Weapon::uniform(WeaponType::Pulse, WeaponMount::Turret, 2);

    // Test ordering between same mount types
    assert!(large_bay_beam < large_bay_pulse); // Same mount, different types

    // Test ordering between different mount types
    assert!(large_bay_beam < medium_bay); // Large bay < Medium bay
    assert!(medium_bay > large_bay_pulse); // Large bay < Medium bay
    assert!(medium_bay < small_bay); // Medium bay < Small bay
    assert!(small_bay > medium_bay_missile); // Medium bay < Small bay
    assert!(medium_bay_missile > medium_bay); // Medium bay < Small bay
    assert!(small_bay < barbette); // Small bay < Barbette
    assert!(small_bay_pulse > small_bay); // Small bay < Barbette
    assert!(small_bay < small_bay_pulse); // Small bay < Barbette
    assert!(small_bay > large_bay_pulse);
    assert!(barbette < turret); // Barbette < Turret
    assert!(turret > barbette); // Barbette < Turret
    assert!(turret < turret_pulse); // Barbette < Turret

    // Test transitivity
    assert!(large_bay_beam < small_bay); // Large bay < Small bay
    assert!(medium_bay < barbette); // Medium bay < Barbette
    assert!(small_bay < turret); // Small bay < Turret

    // Test turret comparison with bays
    assert!(turret > large_bay_beam); // Turret > Large bay
    assert!(turret > medium_bay); // Turret > Medium bay
    assert!(turret > small_bay); // Turret > Small bay

    // A fixed mount is the least capable mount, so it sorts after everything.
    let fixed = Weapon::single(WeaponType::Beam, WeaponMount::FixedMount);
    let fixed_pulse = Weapon::single(WeaponType::Pulse, WeaponMount::FixedMount);
    assert!(fixed > turret);
    assert!(turret < fixed);
    assert!(fixed > barbette);
    assert!(fixed > small_bay);
    assert!(fixed < fixed_pulse);
  }

  #[test_log::test]
  fn test_fixed_mount_naming_and_serde() {
    let fixed = Weapon::single(WeaponType::Missile, WeaponMount::FixedMount);
    assert_eq!(String::from(&fixed), "missile fixed mount");

    // The wire form is a bare string, like the other unit variant (Barbette).
    let json = serde_json::to_string(&fixed).unwrap();
    assert_eq!(json, r#"{"kind":"Missile","mount":"FixedMount"}"#);
    assert_eq!(serde_json::from_str::<Weapon>(&json).unwrap(), fixed);
  }

  #[test_log::test]
  fn test_sensors() {
    // Test Sensors::max
    assert_eq!(Sensors::max(Sensors::Basic, Sensors::Military), Sensors::Military);
    assert_eq!(Sensors::max(Sensors::Advanced, Sensors::Civilian), Sensors::Advanced);
    assert_eq!(Sensors::max(Sensors::Military, Sensors::Military), Sensors::Military);

    // Test conversion to i32
    assert_eq!(i32::from(Sensors::Basic), -4);
    assert_eq!(i32::from(Sensors::Civilian), -2);
    assert_eq!(i32::from(Sensors::Military), 0);
    assert_eq!(i32::from(Sensors::Improved), 1);
    assert_eq!(i32::from(Sensors::Advanced), 2);

    // Test ordering
    assert!(Sensors::Basic < Sensors::Civilian);
    assert!(Sensors::Civilian < Sensors::Military);
    assert!(Sensors::Military < Sensors::Improved);
    assert!(Sensors::Improved < Sensors::Advanced);
  }

  /// Every shipped design's file states enough for its launchers and
  /// sandcasters, so each starts full and the stores are what is beyond them.
  /// A mount is full whatever types its missiles or torpedoes are.
  #[tokio::test]
  async fn shipped_designs_start_with_every_mount_loaded() {
    let munitions = |load: Magazine| {
      [
        load.of(WeaponType::Missile),
        load.of(WeaponType::Torpedo),
        load.sand,
        load.rounds,
      ]
    };
    config_test_ship_templates().await;
    for design in get_ship_templates_snapshot().values() {
      let ship = Ship::new("probe".to_string(), Vec3::zero(), Vec3::zero(), design, None, None);
      let mut loads = Magazine::default();
      for mount in 0..ship.weapons().len() {
        assert_eq!(
          munitions(ship.loaded(mount)),
          munitions(ship.capacity(mount)),
          "{} mount {mount}",
          design.name
        );
        loads = loads.plus(ship.capacity(mount));
      }
      if !design.magazine.is_empty() {
        assert!(
          munitions(loads)
            .iter()
            .zip(munitions(design.magazine))
            .all(|(held, stated)| *held <= stated),
          "{} states less than her mounts hold",
          design.name
        );
      }
    }
  }

  /// Every shipped design carries what it did before mounts held loads --
  /// its stated magazine, or twelve a rack, twenty a caster and three a
  /// torpedo launcher -- except where the book gives a mount more: a bay's
  /// twelve salvos, a barbette's 25 missiles. Each fresh ship has it all
  /// aboard, its mounts full where the stock allows.
  #[tokio::test]
  async fn shipped_designs_carry_what_they_did() {
    config_test_ship_templates().await;
    let templates = get_ship_templates_snapshot();
    for design in templates.values() {
      let ship = Ship::new("probe".to_string(), Vec3::zero(), Vec3::zero(), design, None, None);
      assert_eq!(ship.aboard(), Magazine::for_design(design), "{}", design.name);
      let book_load = design.weapons.iter().any(|weapon| {
        matches!(weapon.mount, WeaponMount::Barbette | WeaponMount::Bay(_)) && weapon.has_kind(WeaponType::Missile)
      });
      if design.magazine.is_empty() && !book_load {
        let before = design.weapons.iter().fold(Magazine::default(), |total, weapon| {
          total.plus(Magazine {
            missiles: 12 * u32::from(weapon.count_of(WeaponType::Missile)),
            torpedoes: 3 * u32::from(weapon.count_of(WeaponType::Torpedo)),
            sand: 20 * u32::from(weapon.count_of(WeaponType::Sand)),
            rounds: 0,
            ..Magazine::default()
          })
        });
        assert_eq!(ship.aboard(), before, "{}", design.name);
      }
      for (mount, weapon) in design.weapons.iter().enumerate() {
        assert!(
          ship.loaded(mount).missiles <= ship.capacity(mount).missiles,
          "{} mount {mount} ({})",
          design.name,
          String::from(weapon)
        );
      }
    }
  }

  /// The book's missile storage is in addition to what the bays hold: the
  /// Dragon's 480 (HG) and the Sloan's 240 (HG) sit in stores behind full bays.
  #[tokio::test]
  async fn book_missile_storage_is_beyond_the_bays() {
    config_test_ship_templates().await;
    let templates = get_ship_templates_snapshot();
    for (name, bays, storage) in [
      ("System Defence Boat - Dragon", 1, 480),
      ("Fleet Escort - P.F. Sloan", 2, 240),
    ] {
      let design = templates.get(name).unwrap_or_else(|| panic!("{name} should be shipped"));
      let ship = Ship::new("probe".to_string(), Vec3::zero(), Vec3::zero(), design, None, None);
      let loaded: u32 = (0..design.weapons.len()).map(|mount| ship.loaded(mount).missiles).sum();
      assert_eq!(loaded, bays * 144, "{name}");
      assert_eq!(ship.aboard().missiles, bays * 144 + storage, "{name}");
    }
  }

  /// A client reading the world sees each ship's criticals: they survive the
  /// trip to the wire and back.
  #[tokio::test]
  async fn criticals_survive_a_round_trip() {
    // Reading a ship back resolves its design, so the designs must be loaded:
    // under nextest each test is a process of its own, and nothing else has.
    config_test_ship_templates().await;
    let mut ship = Ship::default();
    ship.crit_level[ShipSystem::Maneuver as usize] = 2;
    ship.crit_level[ShipSystem::Weapon as usize] = 1;
    let read: Ship = serde_json::from_str(&serde_json::to_string(&ship).unwrap()).unwrap();
    assert_eq!(read.crit_level, ship.crit_level);
  }

  #[test_log::test]
  fn test_fixup_current_values() {
    // Create a ship design template with some values
    let design = Arc::new(ShipDesignTemplate {
      name: "Test Ship".to_string(),
      displacement: 400,
      hull: 100,
      armor: 50,
      maneuver: 4,
      jump: 2,
      power: 200,
      fuel: 1000,
      crew: 20,
      sensors: Sensors::Military,
      stealth: None,
      countermeasures: None,
      computer: 10,
      streamlined: false,
      crew_skills: None,
      weapons: vec![
        Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 2),
        Weapon::single(WeaponType::Pulse, WeaponMount::Bay(BaySize::Small)),
      ],
      screens: vec![],
      features: vec![],
      magazine: crate::ship::Magazine::default(),
      software: vec![],
      computer_bis: false,
      computer_fib: false,
      radiation_shielding: false,
      drive_energy_efficient: 0,
      armoured_bulkheads: vec![],
      screen_energy_efficient: BTreeMap::new(),
      hull_configuration: None,
      frozen_watch: 0,
      tl: 12,
      role: None,
      source: None,
      cost_mcr: None,
    });

    // Create a ship with lower current values
    let mut ship = Ship::new("TestShip".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);

    // Manually set current values to be lower than design values
    ship.current_hull = 50; // Lower than design.hull (100)
    ship.current_armor = 25; // Lower than design.armor (50)
    ship.current_power = 100; // Lower than design.power (200)
    ship.current_maneuver = 2; // Lower than design.maneuver (4)
    ship.current_jump = 1; // Lower than design.jump (2)
    ship.current_fuel = 500; // Lower than design.fuel (1000)
    ship.current_crew = 10; // Lower than design.crew (20)
    ship.current_sensors = Sensors::Basic; // Lower than design.sensors (Military)
    ship.active_weapons = vec![false, false]; // All false
    ship.crit_level = [1; 11]; // All ones
    ship.attack_dm = -2; // Negative value
    ship.dodge_thrust = 2; // Non-zero value

    // Call fixup_current_values
    ship.fixup_current_values();

    // Verify all values are restored to design values
    assert_eq!(ship.current_hull, design.hull);
    assert_eq!(ship.current_armor, design.armor);
    assert_eq!(ship.current_power, design.power);
    assert_eq!(ship.current_maneuver, design.maneuver);
    assert_eq!(ship.current_jump, design.jump);
    assert_eq!(ship.current_fuel, design.fuel);
    assert_eq!(ship.current_crew, design.crew);
    assert_eq!(ship.current_sensors, design.sensors);
    assert_eq!(ship.active_weapons, vec![true, true]);
    assert_eq!(ship.crit_level, [0; 11]);
    assert_eq!(ship.attack_dm, 0);
    assert_eq!(ship.dodge_thrust, 0);

    // Test that values higher than design values are not reduced
    ship.current_hull = 150; // Higher than design.hull
    ship.current_armor = 75; // Higher than design.armor
    ship.current_sensors = Sensors::Advanced; // Higher than design.sensors

    ship.fixup_current_values();

    // Verify higher values are preserved
    assert_eq!(ship.current_hull, 150);
    assert_eq!(ship.current_armor, 75);
    assert_eq!(ship.current_sensors, Sensors::Advanced);
  }

  #[test]
  fn test_stealth_to_i32_conversion() {
    assert_eq!(i32::from(Stealth::Basic), -2);
    assert_eq!(i32::from(Stealth::Improved), -2);
    assert_eq!(i32::from(Stealth::Enhanced), -4);
    assert_eq!(i32::from(Stealth::Advanced), -6);
  }

  #[test]
  fn test_stealth_to_string_conversion() {
    assert_eq!(String::from(Stealth::Basic), "Basic");
    assert_eq!(String::from(Stealth::Improved), "Improved");
    assert_eq!(String::from(Stealth::Enhanced), "Enhanced");
    assert_eq!(String::from(Stealth::Advanced), "Advanced");
  }

  #[test]
  fn test_stealth_string_case_sensitivity() {
    // Verify that the strings match exactly, including case
    let basic = String::from(Stealth::Basic);
    assert_ne!(basic, "basic");
    assert_ne!(basic, "BASIC");

    let improved = String::from(Stealth::Improved);
    assert_ne!(improved, "improved");
    assert_ne!(improved, "IMPROVED");
  }

  #[test]
  fn test_sensors_to_string_conversion() {
    assert_eq!(String::from(Sensors::Basic), "Basic");
    assert_eq!(String::from(Sensors::Civilian), "Civilian");
    assert_eq!(String::from(Sensors::Military), "Military");
    assert_eq!(String::from(Sensors::Improved), "Improved");
    assert_eq!(String::from(Sensors::Advanced), "Advanced");
  }

  #[test]
  fn test_sensors_string_case_sensitivity() {
    // Verify that the strings match exactly, including case
    let improved = String::from(Sensors::Improved);
    assert_ne!(improved, "improved");
    assert_ne!(improved, "IMPROVED");

    let advanced = String::from(Sensors::Advanced);
    assert_ne!(advanced, "advanced");
    assert_ne!(advanced, "ADVANCED");
  }

  #[test]
  fn test_sensors_to_i32_and_string() {
    // Test both conversions for each variant
    let test_cases = vec![
      (Sensors::Basic, -4, "Basic"),
      (Sensors::Civilian, -2, "Civilian"),
      (Sensors::Military, 0, "Military"),
      (Sensors::Improved, 1, "Improved"),
      (Sensors::Advanced, 2, "Advanced"),
    ];

    for (sensor, expected_i32, expected_string) in test_cases {
      assert_eq!(i32::from(sensor), expected_i32);
      assert_eq!(String::from(sensor), expected_string);
    }
  }

  #[test]
  fn test_best_thrust() {
    let design = ShipDesignTemplate {
      name: "Test Ship".to_string(),
      displacement: 400,
      hull: 100,
      armor: 50,
      maneuver: 4,
      jump: 2,
      power: 250,
      fuel: 1000,
      crew: 20,
      sensors: Sensors::Military,
      stealth: None,
      countermeasures: None,
      computer: 10,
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
      screen_energy_efficient: BTreeMap::new(),
      hull_configuration: None,
      frozen_watch: 0,
      tl: 12,
      role: None,
      source: None,
      cost_mcr: None,
    };

    // Test normal case
    assert_eq!(design.best_thrust(250), 4);

    // Test with reduced power
    assert_eq!(design.best_thrust(180), 2);

    // Test case where power calculation results in <= 0
    // With displacement 400, basic systems use 80 power (400/5)
    // Military sensors use 2 more power
    // Thrust 1 requires 40 more power
    // So providing 121 or less power should result in 0 thrust
    assert_eq!(design.best_thrust(122), 1);
    assert_eq!(design.best_thrust(121), 0);
    assert_eq!(design.best_thrust(0), 0);
  }

  /// Each Energy Efficient advantage takes a quarter off the drive's draw, so
  /// the same Power buys more Thrust (High Guard p. 71).
  #[test]
  fn an_energy_efficient_drive_draws_less() {
    let mut design = ShipDesignTemplate {
      displacement: 50_000,
      maneuver: 6,
      ..ShipDesignTemplate::default()
    };
    assert_eq!(design.drive_power(6), 30_000);
    assert_eq!(design.thrust_from_power(7_500), 1);
    design.drive_energy_efficient = 3;
    assert_eq!(design.drive_power(6), 7_500);
    assert_eq!(design.thrust_from_power(7_500), 6);
    assert_eq!(design.thrust_from_power(3_750), 3);
    design.drive_energy_efficient = 5;
    assert_eq!(design.drive_power(6), 7_500, "three is the most it can take off");
  }

  /// A planetoid's basic systems draw on the space it can use (High Guard
  /// pp. 11, 16): the book's Jaellemo prints 6,500 on 50,000 tons.
  #[test]
  fn a_planetoid_runs_basic_systems_on_its_usable_space() {
    let mut design = ShipDesignTemplate {
      displacement: 50_000,
      ..ShipDesignTemplate::default()
    };
    assert_eq!(design.basic_power(), 10_000);
    design.hull_configuration = Some(HullConfiguration::BufferedPlanetoid);
    assert_eq!(design.basic_power(), 6_500);
    design.hull_configuration = Some(HullConfiguration::Planetoid);
    assert_eq!(design.basic_power(), 8_000);
    // The drive is still sized on the whole hull.
    assert_eq!(design.drive_power(6), 30_000);
  }

  /// Screens draw Power (High Guard p. 41) -- 30 a meson screen, 20 a
  /// nuclear damper -- less 25% for each Energy Efficient advantage, and are
  /// a line on the board ahead of the drive.
  #[test]
  fn screens_draw_power() {
    let mut design = ShipDesignTemplate {
      displacement: 50_000,
      maneuver: 6,
      power: 100_000,
      screens: [vec![ScreenType::Meson; 300], vec![ScreenType::NuclearDamper; 9]].concat(),
      ..ShipDesignTemplate::default()
    };
    assert_eq!(design.screen_power(ScreenType::Meson), 9_000);
    assert_eq!(design.screen_power(ScreenType::NuclearDamper), 180);
    design.screen_energy_efficient.insert(ScreenType::Meson, 2);
    assert_eq!(design.screen_power(ScreenType::Meson), 4_500);
    assert_eq!(
      design.screen_power(ScreenType::NuclearDamper),
      180,
      "the advantage is per kind of screen"
    );

    let design = Arc::new(design);
    let ship = Ship::new("Screened".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    let lines = ship.power_lines();
    let meson = lines
      .iter()
      .position(|line| line.system == PowerSystem::Screens(ScreenType::Meson))
      .unwrap();
    let drive = lines.iter().position(|line| line.system == PowerSystem::Maneuver).unwrap();
    assert!(meson < drive, "screens are fed before the drive");
    assert_eq!(lines[meson].draw, 4_500);
    assert_eq!(lines[meson].label, "Meson screens x300");
    assert!(ship.is_powered(PowerSystem::Screens(ScreenType::Meson)));
  }

  /// Energy Efficient takes 25% off each gun's draw, to a quarter, and Energy
  /// Inefficient adds 30% (High Guard p. 70); the turret's own Power is not
  /// the gun's and is unchanged.
  #[test]
  fn energy_efficient_guns_draw_less_power() {
    let gun = |kind, modifiers: Vec<WeaponModifier>| Gun { kind, modifiers };
    let ee = WeaponModifier::EnergyEfficient;
    let turret = |modifiers: Vec<WeaponModifier>| Weapon {
      mount: WeaponMount::Turret,
      guns: (0..3).map(|_| gun(WeaponType::Pulse, modifiers.clone())).collect(),
      count: 1,
      armoured: false,
    };
    assert_eq!(weapon_mount_power(&turret(vec![])), 13);
    assert_eq!(weapon_mount_power(&turret(vec![ee, ee, WeaponModifier::HighYield])), 7);
    assert_eq!(weapon_mount_power(&turret(vec![ee; 5])), 4, "no lower than a quarter");
    assert_eq!(weapon_mount_power(&turret(vec![WeaponModifier::EnergyInefficient])), 16);

    let barbette = |modifiers| Weapon {
      mount: WeaponMount::Barbette,
      guns: vec![gun(WeaponType::Particle, modifiers)],
      count: 1,
      armoured: false,
    };
    assert_eq!(weapon_mount_power(&barbette(vec![ee, ee])), 7, "half of 15, rounded down");
  }

  /// Power times ten passed u32 for a station-sized hull (High Guard p. 64 runs
  /// to a billion tons) and wrapped, or panicked in a debug build.
  /// High Guard p. 26: a gun on a Firmpoint reaches Close at most, which in
  /// Callisto's bands is Short, whatever raised its range; a launcher is left
  /// alone, and a hull of 100 tons has Hardpoints.
  #[test]
  fn a_small_crafts_guns_reach_only_short() {
    let pulse = crate::rules_tables::profile_for(WeaponType::Pulse, &WeaponMount::FixedMount)
      .unwrap()
      .with_modifiers(WeaponType::Pulse, &[WeaponModifier::LongRange]);
    assert_eq!(pulse.max_range, Some(Range::VeryLong), "Long Range adds a band");
    assert_eq!(pulse.on_hull(16).max_range, Some(Range::Short), "not past Close by any means");
    assert_eq!(pulse.on_hull(100).max_range, Some(Range::VeryLong), "100 tons has Hardpoints");
    let missile = crate::rules_tables::profile_for(WeaponType::Missile, &WeaponMount::FixedMount).unwrap();
    assert_eq!(missile.on_hull(16), missile, "missiles are not limited");
  }

  /// A Firmpoint weapon draws 25% less, rounding up: a fighter's pulse laser
  /// 3 where it would draw 4.
  #[test]
  fn a_small_crafts_weapons_draw_a_quarter_less() {
    let laser = Weapon::single(WeaponType::Pulse, WeaponMount::FixedMount);
    let draw = |tons: u32| {
      let design = Arc::new(ShipDesignTemplate {
        name: "Fighter".to_string(),
        displacement: tons,
        hull: 4,
        power: 100,
        maneuver: 6,
        weapons: vec![laser.clone()],
        ..ShipDesignTemplate::default()
      });
      let ship = Ship::new("Fighter".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
      ship
        .power_lines()
        .iter()
        .find(|line| line.system == PowerSystem::Weapon(0))
        .map(|line| line.draw)
    };
    assert_eq!(draw(10), Some(3));
    assert_eq!(draw(100), Some(4));
  }

  #[test]
  fn a_small_hull_drive_draws_what_its_thrust_needs() {
    let fighter = ShipDesignTemplate {
      displacement: 16,
      hull: 8,
      maneuver: 8,
      ..ShipDesignTemplate::default()
    };
    assert_eq!(fighter.drive_power(8), 13, "12.8, rounded up");
    assert_eq!(fighter.drive_power(6), 10, "9.6, rounded up");
    for thrust in 1..=8 {
      assert_eq!(fighter.thrust_from_power(fighter.drive_power(thrust)), thrust);
    }
  }

  #[test]
  fn thrust_from_power_at_station_scale() {
    let station = ShipDesignTemplate {
      displacement: 1_000_000_000,
      hull: 666_666_667,
      maneuver: 6,
      ..ShipDesignTemplate::default()
    };
    assert_eq!(station.thrust_from_power(u32::MAX), 6);
    assert_eq!(station.thrust_from_power(300_000_000), 3);
    // Basic systems take 200,000,000; the rest drives Thrust 6 at most.
    assert_eq!(station.best_thrust(u32::MAX), 6);
    assert_eq!(station.best_thrust(500_000_010), 3);

    let dreadnought = ShipDesignTemplate {
      displacement: 1_000_000,
      maneuver: 6,
      ..ShipDesignTemplate::default()
    };
    assert_eq!(dreadnought.thrust_from_power(600_000), 6);
    assert_eq!(dreadnought.best_thrust(500_010), 3);
  }

  #[test]
  fn test_weapon_type_is_laser() {
    // Test laser weapons
    assert!(WeaponType::Beam.is_laser());
    assert!(WeaponType::Pulse.is_laser());

    // Test non-laser weapons
    assert!(!WeaponType::Missile.is_laser());
    assert!(!WeaponType::Sand.is_laser());
    assert!(!WeaponType::Particle.is_laser());
  }

  #[test]
  fn test_ship_system_to_string() {
    let test_cases = vec![
      (ShipSystem::Hull, "hull"),
      (ShipSystem::Armor, "armor"),
      (ShipSystem::Jump, "jump drive"),
      (ShipSystem::Maneuver, "maneuver drive"),
      (ShipSystem::Powerplant, "power plant"),
      (ShipSystem::Crew, "crew"),
      (ShipSystem::Weapon, "a weapon"),
      (ShipSystem::Sensors, "sensors"),
      (ShipSystem::Fuel, "fuel"),
      (ShipSystem::Bridge, "bridge"),
      (ShipSystem::Cargo, "cargo"),
    ];

    for (system, expected) in test_cases {
      assert_eq!(String::from(system), expected);
    }
  }

  #[test_log::test]
  fn test_reset_temporary_bonuses_clears_evade_boost_used() {
    let mut ship = Ship::new(
      "TestShip".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );

    // Engineer flag also covered alongside evade for symmetry.
    ship.set_engineer_action_taken(true);
    ship.set_evade_boost_used(true);
    assert!(ship.has_engineer_action_taken());
    assert!(ship.has_evade_boost_used());

    ship.reset_temporary_bonuses();

    assert!(!ship.has_engineer_action_taken());
    assert!(!ship.has_evade_boost_used());
  }

  /// "+1 per Thrust" reads the loudest burn of the round and rounds down.
  #[test]
  fn thrust_in_g_takes_the_loudest_segment() {
    let design = Arc::new(ShipDesignTemplate::default());
    let mut ship = Ship::new("Test".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);

    // Drifting.
    ship.plan = FlightPlan::acceleration(Vec3::zero());
    assert_eq!(ship.thrust_in_g(), 0);

    // Just under 1G rounds down to nothing.
    ship.plan = FlightPlan::acceleration(Vec3::new(9.0, 0.0, 0.0));
    assert_eq!(ship.thrust_in_g(), 0);

    // Exactly 3G.
    ship.plan = FlightPlan::acceleration(Vec3::new(3.0 * crate::entity::G, 0.0, 0.0));
    assert_eq!(ship.thrust_in_g(), 3);

    // Two segments: the louder one is what a sensop notices, whichever order
    // they come in.
    ship.plan = FlightPlan::new(
      (Vec3::new(crate::entity::G, 0.0, 0.0), 100).into(),
      Some((Vec3::new(4.0 * crate::entity::G, 0.0, 0.0), 100).into()),
    );
    assert_eq!(ship.thrust_in_g(), 4);

    ship.plan = FlightPlan::new(
      (Vec3::new(4.0 * crate::entity::G, 0.0, 0.0), 100).into(),
      Some((Vec3::new(crate::entity::G, 0.0, 0.0), 100).into()),
    );
    assert_eq!(ship.thrust_in_g(), 4);
  }

  /// Heat is the sum of every critical the ship is carrying.
  #[test]
  fn crit_severity_sums_across_systems() {
    let design = Arc::new(ShipDesignTemplate::default());
    let mut ship = Ship::new("Test".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    assert_eq!(ship.total_crit_severity(), 0);

    ship.crit_level[0] = 2;
    ship.crit_level[5] = 3;
    assert_eq!(ship.total_crit_severity(), 5);
  }
}

/// Spinal mounts in the design format, the magazine and the "held still"
/// record.
#[cfg(test)]
mod spinal_tests {
  use super::*;
  use cgmath::Zero;

  /// `{"Spinal": 3}` at the design's TL, or with the weapon's own TL, and
  /// both written back as they were read.
  #[test]
  fn spinal_mounts_round_trip() {
    for json in [
      serde_json::json!({"kind": "Meson", "mount": {"Spinal": 3}}),
      serde_json::json!({"kind": "Particle", "mount": {"Spinal": {"multiple": 2, "tl": 12}}}),
      serde_json::json!({"kind": "Meson", "mount": {"Spinal": 2}, "armoured": true}),
    ] {
      let weapon: Weapon = serde_json::from_value(json.clone()).unwrap();
      assert!(weapon.mount.spinal_multiple().is_some());
      assert_eq!(serde_json::to_value(&weapon).unwrap(), json);
    }
    let weapon: Weapon = serde_json::from_value(serde_json::json!({"kind": "Meson", "mount": {"Spinal": 3}})).unwrap();
    assert_eq!(weapon.mount, WeaponMount::Spinal { multiple: 3, tl: None });
    assert!(!weapon.armoured, "a mount is bare unless the design says otherwise");
    assert_eq!(String::from(&weapon), "meson spinal mount (3×)");
    // A spinal is a single weapon: an entry of two is two spinals.
    let two = form_batteries(&[weapon.clone().times(2)], 100_000);
    assert_eq!(two.len(), 2);
    assert!(two.iter().all(|weapon| weapon.mounts() == 1));
  }

  /// The tonnage and Hardpoints a design's spinal takes.
  #[test]
  fn spinal_size_uses_the_stated_tl_or_the_designs() {
    let wind = Weapon::single(WeaponType::Meson, WeaponMount::Spinal { multiple: 3, tl: None });
    assert_eq!(spinal_size(&wind, 15), Some((18_000, 180)));
    let azhanti = Weapon::single(
      WeaponType::Particle,
      WeaponMount::Spinal {
        multiple: 2,
        tl: Some(12),
      },
    );
    assert_eq!(spinal_size(&azhanti, 14), Some((6_300, 63)));
    assert_eq!(spinal_size(&Weapon::single(WeaponType::Meson, WeaponMount::Barbette), 15), None);
  }

  /// A spinal leads the armament.
  #[test]
  fn a_spinal_sorts_first() {
    let mut weapons = [
      Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 3),
      Weapon::single(WeaponType::Missile, WeaponMount::Bay(BaySize::Large)),
      Weapon::single(WeaponType::Meson, WeaponMount::Spinal { multiple: 1, tl: None }),
    ];
    weapons.sort();
    assert!(weapons[0].mount.spinal_multiple().is_some());
  }

  /// Railgun spinals come with five rounds, and a stated magazine adds its
  /// own; a mass driver has only what is stated (High Guard pp. 35-36).
  #[test]
  fn spinal_rounds_are_stores() {
    let design = |weapons, magazine| ShipDesignTemplate {
      name: "Monitor".to_string(),
      displacement: 30_000,
      tl: 12,
      weapons,
      magazine,
      ..ShipDesignTemplate::default()
    };
    let railgun = Weapon::single(WeaponType::Railgun, WeaponMount::Spinal { multiple: 1, tl: None });
    let driver = Weapon::single(WeaponType::MassDriver, WeaponMount::Spinal { multiple: 1, tl: None });
    assert_eq!(
      Magazine::for_design(&design(vec![railgun.clone()], Magazine::default())).rounds,
      5
    );
    let stated = Magazine {
      rounds: 3,
      ..Magazine::default()
    };
    assert_eq!(Magazine::for_design(&design(vec![railgun.clone()], stated)).rounds, 8);
    assert_eq!(
      Magazine::for_design(&design(vec![driver.clone()], Magazine::default())).rounds,
      0
    );
    assert_eq!(Magazine::for_design(&design(vec![driver], stated)).rounds, 3);
    let ship = Ship::new(
      "Monitor".to_string(),
      Vec3::zero(),
      Vec3::zero(),
      &Arc::new(design(vec![railgun], stated)),
      None,
      None,
    );
    assert_eq!(ship.magazine.rounds, 8, "all of them in stores");
    assert_eq!(ship.loaded(0), Magazine::default());
    assert!(!ship.can_reload(0, None), "nothing to reload: they feed it from stores");
    // No rounds on the wire for a ship that has none.
    assert!(serde_json::to_value(Magazine::default()).unwrap().get("rounds").is_none());
  }

  /// A ship holds still for a round when she spends no Thrust and takes no
  /// evasive action in it.
  #[test]
  fn held_still_is_last_rounds_burn_and_dodge() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Fighter".to_string(),
      displacement: 10,
      hull: 4,
      maneuver: 6,
      power: 100,
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new("Fighter".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    assert!(!ship.held_still, "nothing is known before a round is flown");
    ship.plan = FlightPlan::acceleration(Vec3::zero());
    ship.update();
    assert!(ship.held_still, "drifting");
    ship.plan = FlightPlan::acceleration(Vec3::new(G, 0.0, 0.0));
    ship.update();
    assert!(!ship.held_still, "under thrust");
    ship.plan = FlightPlan::acceleration(Vec3::zero());
    ship.update();
    assert!(ship.held_still);
    ship.set_pilot_actions(Some(2), None).unwrap();
    ship.update();
    assert!(!ship.held_still, "dodging is evasive action");
  }

  /// A design with a spinal it cannot carry is refused on load.
  #[test]
  fn an_impossible_spinal_is_a_design_problem() {
    let design = ShipDesignTemplate {
      name: "Overgunned".to_string(),
      displacement: 20_000,
      tl: 15,
      weapons: vec![Weapon::single(
        WeaponType::Meson,
        WeaponMount::Spinal { multiple: 3, tl: None },
      )],
      ..ShipDesignTemplate::default()
    };
    let problems = design.spinal_problems();
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("half"), "{problems:?}");
    let fine = ShipDesignTemplate {
      displacement: 75_000,
      ..design
    };
    assert_eq!(fine.spinal_problems(), Vec::<String>::new());
  }
}

/// The capitals step 7 adds for Keelhaven (High Guard 2022, with the HG FAQ's
/// spinal multiples): each loads, with a legal spinal of the printed tonnage,
/// the printed hull, its turrets and bays formed into batteries the hull
/// allows, and its magazine split between the mounts and the stores.
#[cfg(test)]
mod capital_design_tests {
  use super::*;

  struct Printed {
    name: &'static str,
    tons: u32,
    hull: u32,
    armor: u32,
    spinal_multiple: u8,
    spinal_tons: u32,
    /// Weapon entries once formed into batteries, the spinal first.
    entries: usize,
    /// Every mount, the spinal and each point-defence battery counting one.
    mounts: u32,
    /// Missiles and sand stored beyond what the mounts hold.
    stores: (u32, u32),
  }

  const PRINTED: [Printed; 4] = [
    // HG pp. 255-256. 50 medium missile bays hold twelve salvos of 24 each.
    Printed {
      name: "Battle Rider - Hadrian",
      tons: 50_000,
      hull: 27_500,
      armor: 30,
      spinal_multiple: 3,
      spinal_tons: 18_000,
      entries: 32,
      mounts: 1 + 2 + 6 + 50 + 25 + 100 + 100 + 9,
      stores: (8_640, 4_500),
    },
    // HG pp. 247-249. No launchers: the missiles are her fighters'.
    Printed {
      name: "Planetoid Monitor - Jaellemo",
      tons: 50_000,
      hull: 31_250,
      armor: 15,
      spinal_multiple: 2,
      spinal_tons: 12_000,
      entries: 34,
      mounts: 1 + 100 + 100 + 20 + 30 + 15,
      stores: (2_400, 3_000),
    },
    // HG pp. 265-267.
    Printed {
      name: "Strike Carrier - Wind",
      tons: 75_000,
      hull: 41_250,
      armor: 11,
      spinal_multiple: 3,
      spinal_tons: 18_000,
      entries: 34,
      mounts: 1 + 9 + 32 + 200 + 100 + 10 + 10 + 8,
      stores: (3_840, 3_000),
    },
    // HG pp. 237-239.
    Printed {
      name: "Light Cruiser - Valiant",
      tons: 30_000,
      hull: 16_500,
      armor: 15,
      spinal_multiple: 1,
      spinal_tons: 6_000,
      entries: 22,
      mounts: 1 + 1 + 160 + 50 + 25 + 4,
      stores: (9_600, 1_320),
    },
  ];

  /// The carriers' facilities as HG prints them (plan, Keelhaven table):
  /// berths, and the tube and deck rates from the FAQ. A design without
  /// any is no carrier, and loads as it always has.
  #[test_log::test(tokio::test)]
  async fn the_keelhaven_carriers_state_their_facilities() {
    let templates = load_ship_templates_from_dir(DEFAULT_SHIP_TEMPLATES_DIR).await.unwrap();
    let ship = |name: &str| Ship::new(name.to_string(), Vec3::zero(), Vec3::zero(), &templates[name], None, None);
    let jaellemo = ship("Planetoid Monitor - Jaellemo");
    assert_eq!(jaellemo.berths().len(), 31, "28 docking spaces and 3 hangars");
    assert!(jaellemo.berths().iter().all(|b| *b == 50));
    assert_eq!(jaellemo.launch_per_round(50), 10);
    assert_eq!(jaellemo.recover_per_round(50), 10);
    assert_eq!(jaellemo.launch_per_round(500), 10, "the tube is sized for 500 tons");
    assert_eq!(jaellemo.launch_per_round(501), 0);
    assert!(jaellemo.has_berth_for(50) && !jaellemo.has_berth_for(51));
    let deck = jaellemo.flight_deck().unwrap();
    assert_eq!(
      (deck.berths, deck.berths_free, deck.tube_tons, deck.deck_tons),
      (31, 31, 500, 500)
    );

    let wind = ship("Strike Carrier - Wind");
    assert_eq!(wind.berths(), vec![10; 80]);
    assert_eq!((wind.launch_per_round(10), wind.recover_per_round(10)), (10, 10));
    assert!(!wind.has_berth_for(50), "her berths take light fighters only");
    // The tube and deck draw Power; switched off, they launch nothing.
    let mut dark = ship("Strike Carrier - Wind");
    for (index, feature) in dark.design.features.clone().iter().enumerate() {
      if feature.power > 0 {
        dark.set_online(PowerSystem::Feature(index), false);
      }
    }
    assert_eq!((dark.launch_per_round(10), dark.recover_per_round(10)), (0, 0));
    assert!(dark.is_carrier(), "the berths are still there");

    let hadrian = ship("Battle Rider - Hadrian");
    assert_eq!(hadrian.berths(), vec![40; 6]);
    assert_eq!(hadrian.launch_per_round(40), 0, "no tube: launching pins her");
    let valiant = ship("Light Cruiser - Valiant");
    assert_eq!(valiant.berths(), vec![50; 5]);

    let buccaneer = ship("Buccaneer");
    assert!(!buccaneer.is_carrier());
    assert_eq!(buccaneer.flight_deck(), None);
    assert!(!serde_json::to_string(&buccaneer).unwrap().contains("embarked"));
  }

  /// A facility's `count` is one unless stated, and the kinds round-trip.
  #[test]
  fn facilities_round_trip_with_a_default_count() {
    let kind: FeatureKind = serde_json::from_str(r#"{"LaunchTube": {"craft_tons": 100}}"#).unwrap();
    assert_eq!(
      kind,
      FeatureKind::LaunchTube {
        craft_tons: 100,
        count: 1
      }
    );
    let kind: FeatureKind = serde_json::from_str(r#"{"DockingClamp": {"max_tons": 300, "count": 2}}"#).unwrap();
    assert_eq!(
      kind,
      FeatureKind::DockingClamp {
        max_tons: 300,
        count: 2
      }
    );
    let written = serde_json::to_string(&FeatureKind::DockingSpace {
      craft_tons: 50,
      count: 28,
    })
    .unwrap();
    assert_eq!(written, r#"{"DockingSpace":{"craft_tons":50,"count":28}}"#);
    assert_eq!(serde_json::to_string(&FeatureKind::RepairDrones).unwrap(), r#""RepairDrones""#);
  }

  #[test_log::test(tokio::test)]
  async fn the_keelhaven_capitals_are_built_as_printed() {
    let templates = load_ship_templates_from_dir(DEFAULT_SHIP_TEMPLATES_DIR).await.unwrap();
    for printed in &PRINTED {
      let name = printed.name;
      // A spinal that fails its checks is skipped on load, so loading at all
      // says it passed them.
      let design = templates.get(name).unwrap_or_else(|| panic!("{name} did not load"));
      assert_eq!(
        (design.displacement, design.hull, design.armor),
        (printed.tons, printed.hull, printed.armor),
        "{name}"
      );
      assert!(design.spinal_problems().is_empty(), "{name}: {:?}", design.spinal_problems());
      assert_eq!(
        crate::rules_tables::hull_points_note(design.displacement, design.hull),
        None,
        "{name}"
      );

      let spinal = &design.weapons[0];
      assert_eq!(spinal.mount.spinal_multiple(), Some(printed.spinal_multiple), "{name}");
      assert_eq!(spinal.primary_kind(), WeaponType::Meson, "{name}");
      assert_eq!(
        spinal_size(spinal, design.tl).map(|(tons, _)| tons),
        Some(printed.spinal_tons),
        "{name}"
      );

      let limit = battery_limit(design.displacement);
      assert_eq!(design.weapons.len(), printed.entries, "{name}");
      assert!(design.weapons.iter().all(|weapon| weapon.mounts() <= limit), "{name}");
      let mounts: u32 = design.weapons.iter().map(|weapon| u32::from(weapon.mounts())).sum();
      assert_eq!(mounts, printed.mounts, "{name}");

      // Every mount starts full; the book's storage is what is left over.
      let ship = Ship::new(name.to_string(), Vec3::zero(), Vec3::zero(), design, None, None);
      for (id, weapon) in design.weapons.iter().enumerate() {
        assert_eq!(ship.loaded(id), ship.capacity(id), "{name}: {weapon:?} is not full");
      }
      assert_eq!((ship.magazine.missiles, ship.magazine.sand), printed.stores, "{name}");
    }
  }
}
