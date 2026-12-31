//! Tactical verbs: what a commander says, turned into what a console sends.
//!
//! A commander -- the AI, or one day a human pressing "Intercept to Medium"
//! -- decides in coarse terms: close with that ship to Medium range, shoot
//! her drive, keep quiet. Nothing here decides anything. It does the
//! arithmetic a crew would do by hand and returns the same requests a crew's
//! consoles would send: a plan from the same solver the pilot's computer
//! uses, fire orders that name only guns that can reach, emissions set from a
//! posture.
//!
//! [`orders`] is the entry point. The helpers it uses to read the board --
//! [`band_between`], [`weapons_that_bear`] -- are public too, because a
//! commander needs the same answers to decide.

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::wildcard_enum_match_arm)]

use std::sync::OnceLock;

use cgmath::{InnerSpace, Zero};
use serde::{Deserialize, Serialize};

use crate::action::{BoostTarget, ShipAction};
use crate::combat::{
  attack_terms, find_range_band, point_defense_score, AttackSituation, HitMods, STANDARD_ROLL_THRESHOLD,
};
use crate::computer::{plot_course, FlightPathResult, PathMode};
use crate::debug;
use crate::entity::{detection_terms, emissions_of, Entities, Entity, Vec3, DEFAULT_ACCEL_DURATION, DELTA_TIME_F64, G};
use crate::gravity::{self, Body};
use crate::payloads::{
  CaptainActionMsg, RequestMsg, SetPilotActions, SetPlanMsg, SetShipEmissions, SetSoftwareRunning,
};
use crate::rules_tables::{damage_multiple, profile_for, RANGE_BANDS};
use crate::ship::{
  uses_munitions, FlightPlan, Magazine, MountClass, PilotGuns, PowerSystem, Range, Salvo, Ship, ShipSystem, Weapon,
  WeaponMount, WeaponProfile, WeaponType,
};
use crate::software::SoftwareKind;

/// How hard a ship tries not to be seen. A constraint over every other order,
/// not an order of its own.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Posture {
  /// Nothing radiates: no active sensors, no transmitting, no sharing.
  Silent,
  /// Listen, and share the picture with the team. Sharing is an emission.
  Passive,
  /// Sweep and lock: active sensors on.
  Active,
}

/// What the helm does this round.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub enum Helm {
  /// Keep the current plan.
  #[default]
  Hold,
  /// Close with a ship and arrive inside a range band, matching her velocity.
  Intercept { target: String, band: Range },
  /// Stay inside a range band of a ship, matching her velocity.
  HoldRange { target: String, band: Range },
  /// Burn straight away from a ship at full thrust.
  OpenRange { target: String },
  /// Go to a point and stop there. Metres, in the scenario's frame.
  Station { position: [f64; 3] },
  /// Fly in a squadron behind its guide: keep station on her while she flies
  /// `guide_helm`, held to `guide_cap` G. In station -- inside Short of her
  /// and drifting less than that in a round -- a follower flies the guide's
  /// own course, so the two stay together; out of it, she plots a rendezvous
  /// back to the guide, knowing the guide's burn because the guide is a friend.
  /// The guide flies `guide_helm` under her own order; this is for the rest.
  Follow {
    guide: String,
    guide_helm: Box<Helm>,
    guide_cap: Option<f64>,
  },
}

/// Fire on a ship.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Engage {
  pub target: String,
  /// Which mounts, by index. Empty means every one that can reach.
  #[serde(default)]
  pub weapons: Vec<usize>,
  /// A called shot on this system, for the guns that can call one.
  #[serde(default)]
  pub called: Option<ShipSystem>,
}

/// A sensor operator's order.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum SensorVerb {
  Lock { target: String },
  BreakLock { target: String },
  JamMissiles,
  JamComms { target: String },
}

/// An engineer's order.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum EngineerVerb {
  /// Repair the worst-damaged of these systems, in this order of preference.
  Repair {
    priority: Vec<ShipSystem>,
  },
  OverloadDrive,
  OverloadPlant,
  /// Shut a system down to free its Power, or bring it back (Offline
  /// System). Shutting down is an Engineer (power) check.
  Power {
    system: PowerSystem,
    online: bool,
  },
  /// Jump out: the ship leaves the fight. Needs the drive, fuel, Jump Control
  /// running, the computer and astrogation stations working, and clear
  /// space: 100 diameters from every body.
  Jump,
}

/// Something the captain's leadership points can be spent on: a +1 to one of
/// this ship's rolls this round. Listed in priority order; the captain's
/// check decides how many are bought.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum Boost {
  /// One mount's attack.
  Fire { mount: usize },
  /// One mount's point-defence shot.
  PointDefence { mount: usize },
  /// One sensor operator's action.
  Sensor { operator: usize },
  /// One engineer's check.
  Engineer { engineer: usize },
  /// The pilot's dodge against the first attack.
  Dodge,
  /// The pilot's assist-gunners check.
  AssistGunners,
  /// The search for one ship not yet found.
  Detection { target: String },
}

/// Start or stop a program on the ship's computer. Free; takes effect at once,
/// within the computer's bandwidth.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoftwareOrder {
  pub program: SoftwareKind,
  pub running: bool,
}

/// Flight operations: what a carrier does with her craft, and what a craft
/// does about her carrier. A commander may give one; left to the crews
/// ([`flight`]), a carrier launches when an enemy is within Very Long and a
/// craft goes home when her loads are spent, when nothing is left to fight,
/// or when her carrier is about to jump.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum Flight {
  /// A carrier launches: `craft` by name, or every ready craft aboard when
  /// empty (see [`ready_craft`]), the first `count` of them (the tubes'
  /// rate when `None`). More than the tubes take in a round wait aboard.
  Launch {
    #[serde(default)]
    craft: Vec<String>,
    #[serde(default)]
    count: Option<u32>,
  },
  /// A craft goes home: the helm closes on `carrier` and matches her
  /// velocity, and the pilot gives *Land* once she is within reach.
  Land { carrier: String },
  /// No flight operation: a carrier keeps her craft aboard; a craft stays
  /// out, going home only once her loads are spent, and any *Land* she had
  /// standing is withdrawn.
  Hold,
}

/// One ship's orders for a round, in a commander's terms.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Intent {
  /// `None` leaves emissions as they are.
  #[serde(default)]
  pub posture: Option<Posture>,
  #[serde(default)]
  pub helm: Helm,
  /// The most thrust the helm may use, in G, fractions allowed. Every G of
  /// burn is +1 to anyone looking for the ship, so a ship creeping up unseen
  /// burns gently. `None` uses the whole drive.
  #[serde(default)]
  pub max_thrust: Option<f64>,
  /// Thrust to hold back for dodging. `None` leaves it as it is.
  #[serde(default)]
  pub evade: Option<u8>,
  /// Keep `evade` even when running. A pilot getting away uses the whole
  /// drive, but an order to dodge outranks that habit.
  #[serde(default)]
  pub keep_dodge: bool,
  /// Thrust the pilot leaves for the helm, in G, when fire coming at a ship
  /// under way would have her dodge with more than `evade`.
  #[serde(default)]
  pub least_burn: u8,
  /// Withdraw everything the ship has queued before giving these orders. Fire
  /// orders stand from round to round until replaced, so a ship told to stop
  /// firing goes on with the old ones unless this is set.
  #[serde(default)]
  pub start_afresh: bool,
  #[serde(default)]
  pub fire: Vec<Engage>,
  /// Mounts to put on point defence this round, by index: laser turrets,
  /// which then do not fire. Batteries defend on their own and sand is thrown
  /// on its own, so neither needs ordering.
  #[serde(default)]
  pub defend: Vec<usize>,
  /// Put exactly the mounts in `defend` on point defence, and none if it is
  /// empty. Unset, an empty `defend` leaves the choice to the crews
  /// ([`crew_point_defence`]); a commander that decides point defence for
  /// itself, as a network with a head for it does, sets this.
  #[serde(default)]
  pub defend_as_ordered: bool,
  /// Mounts to reload this round, by index, in the order spare gunners take
  /// them: launchers and sandcasters below their load. Once the spares are
  /// spoken for, a mount's own gunner reloads it, and it then neither fires
  /// nor defends. `None` leaves the choice to [`reloads`].
  #[serde(default)]
  pub reload: Option<Vec<usize>>,
  /// A flight operation: a carrier's launch, a craft's return to her
  /// carrier, or neither. `None` leaves it to [`flight`].
  #[serde(default)]
  pub flight: Option<Flight>,
  /// One per sensor operator aboard, in order; extras are dropped.
  #[serde(default)]
  pub sensors: Vec<SensorVerb>,
  /// One per engineer aboard, in order; extras are dropped.
  #[serde(default)]
  pub engineering: Vec<EngineerVerb>,
  /// Programs to stop or start. Stops are applied first, so a program can be
  /// swapped for another in one round.
  #[serde(default)]
  pub software: Vec<SoftwareOrder>,
  /// The pilot assists the gunners. `None` leaves it as it is.
  #[serde(default)]
  pub assist_gunners: Option<bool>,
  /// Systems for the Auto-Repair program to attempt, one per point it has.
  #[serde(default)]
  pub computer_repair: Vec<ShipSystem>,
  /// The captain's boosts, most wanted first. Empty: the captain does not
  /// make the check.
  #[serde(default)]
  pub boosts: Vec<Boost>,
  /// One sentence on why, for the people this ship reports to.
  #[serde(default)]
  pub rationale: String,
}

/// The range band two ships are in of each other.
#[must_use]
pub fn band_between(a: &Ship, b: &Ship) -> Range {
  band_at((a.get_position() - b.get_position()).magnitude())
}

/// The range band a distance in metres falls into.
#[must_use]
pub fn band_at(distance: f64) -> Range {
  // Saturating: anything past u32 metres is Distant anyway.
  #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
  find_range_band(distance.clamp(0.0, f64::from(u32::MAX)) as u32)
}

/// A distance comfortably inside a band, to aim for rather than its edge: a
/// quarter of the way in from its near side, so a little drift does not tip
/// the ship into the next band.
#[must_use]
pub fn aim_point(band: Range) -> f64 {
  let edges: Vec<f64> = std::iter::once(0.0)
    .chain(RANGE_BANDS.iter().map(|edge| f64::from(*edge)))
    .collect();
  let index = band as usize;
  match (edges.get(index), edges.get(index + 1)) {
    (Some(near), Some(far)) => near + (far - near) / 4.0,
    // Distant has no far side: aim a little beyond Very Long.
    _ => f64::from(RANGE_BANDS[RANGE_BANDS.len() - 1]) * 1.2,
  }
}

/// The edges of a band, in metres.
fn band_edges(band: Range) -> (f64, f64) {
  let edges: Vec<f64> = std::iter::once(0.0)
    .chain(RANGE_BANDS.iter().map(|edge| f64::from(*edge)))
    .collect();
  let index = band as usize;
  (
    edges.get(index).copied().unwrap_or(f64::MAX),
    edges.get(index + 1).copied().unwrap_or(f64::MAX),
  )
}

/// Whether a gun is an attack at all: point defence, sand and repulsors are
/// not fired at a ship.
fn offensive(kind: WeaponType) -> bool {
  !matches!(kind, WeaponType::Sand | WeaponType::PointDefense | WeaponType::Repulsor)
}

/// How many missiles one launch from this mount puts in flight, firing
/// `kind`, and how many points of a point-defence pool each one costs: a
/// torpedo two, a missile one. `None` if `kind` is not a launcher here.
#[must_use]
pub fn launch_size(weapon: &Weapon, kind: WeaponType) -> Option<(u32, u32)> {
  let firing = weapon.firing(kind)?;
  let missiles = match profile_for(kind, firing.mount)?.salvo? {
    Salvo::PerGun => u32::from(firing.count),
    Salvo::Fixed(missiles) => u32::from(missiles),
  };
  // A missile battery throws every launcher's salvo as one.
  let missiles = missiles * u32::from(weapon.mounts());
  Some((missiles, if kind == WeaponType::Torpedo { 2 } else { 1 }))
}

/// The mounts on `ship` that can fire on a target at this range, each with the
/// gun kind that would fire: its direct-fire guns if they reach, else its
/// launcher. Launchers always bear -- the salvo flies to its target. Mounts
/// switched off do not bear.
#[must_use]
pub fn weapons_that_bear(ship: &Ship, range: Range) -> Vec<(usize, WeaponType)> {
  ship
    .weapons()
    .iter()
    .enumerate()
    .filter(|(index, _)| ship.active_weapons.get(*index).copied().unwrap_or(true))
    .filter_map(|(index, weapon)| {
      weapon
        .kinds()
        .into_iter()
        .filter(|kind| offensive(*kind))
        .filter_map(|kind| {
          let firing = weapon.firing(kind)?;
          let profile = profile_for(kind, firing.mount)?
            .with_modifiers(kind, firing.modifiers)
            .on_hull(ship.design.displacement);
          let reaches = profile.salvo.is_some() || profile.reaches(range);
          // A mount fires one kind of gun a round. Direct fire whenever it
          // reaches -- it lands this round, cannot be shot down, and a mixed
          // turret usually has more of it -- and the launcher only when
          // nothing else does. Among direct-fire guns, the most of them, then
          // the longest reach.
          let guns = weapon.guns.iter().filter(|gun| gun.kind == kind).count();
          reaches.then_some((profile.salvo.is_none(), guns, profile.max_range, kind))
        })
        .max_by(|a, b| {
          (a.0, a.1, a.2)
            .partial_cmp(&(b.0, b.1, b.2))
            .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(_, _, _, kind)| (index, kind))
    })
    .collect()
}

/// What one mount can do, as a gunner's card would put it: the gun it
/// attacks with and that gun's profile in this mount, the mount's damage
/// multiple, and the reactions it offers.
#[derive(Debug, Clone, PartialEq)]
pub struct MountCard {
  /// The attacking gun: its direct-fire guns if it has any (most of them,
  /// then the longest reach), otherwise its launcher.
  /// `None` for a mount that cannot attack (sand alone, a battery).
  pub attack: Option<(WeaponType, WeaponProfile)>,
  /// How many of that gun the mount holds.
  pub guns: usize,
  /// A launcher in the same mount, fired instead when its direct-fire guns
  /// do not reach.
  pub launcher: Option<(WeaponType, WeaponProfile)>,
  /// Damage multiple from the mount: 1 for turrets, 3 for a barbette, 10 and
  /// up for bays.
  pub multiple: u32,
  /// Can be ordered to point defence: a turret with lasers in it.
  pub point_defence: bool,
  /// Carries a sandcaster, which reacts on its own.
  pub sand: bool,
  /// A point-defence battery, which defends on its own.
  pub battery: bool,
}

/// The card for one mount.
#[must_use]
pub fn mount_card(weapon: &Weapon) -> MountCard {
  let candidates: Vec<(WeaponType, WeaponProfile, usize)> = weapon
    .kinds()
    .into_iter()
    .filter(|kind| offensive(*kind))
    .filter_map(|kind| {
      let profile = profile_for(kind, &weapon.mount)?;
      Some((kind, profile, weapon.guns.iter().filter(|gun| gun.kind == kind).count()))
    })
    .collect();
  // As `weapons_that_bear` chooses: direct fire first (most guns, then the
  // longest reach), the launcher only when there is nothing else.
  let direct = candidates
    .iter()
    .filter(|(_, profile, _)| profile.salvo.is_none())
    .max_by_key(|(_, profile, guns)| (*guns, profile.max_range.map_or(0, |range| range as u8)));
  let launcher = candidates.iter().find(|(_, profile, _)| profile.salvo.is_some());
  let chosen = direct.or(launcher);
  MountCard {
    attack: chosen.map(|(kind, profile, _)| (*kind, *profile)),
    guns: chosen.map_or(0, |(_, _, guns)| *guns),
    launcher: if direct.is_some() {
      launcher.map(|(kind, profile, _)| (*kind, *profile))
    } else {
      None
    },
    multiple: damage_multiple(MountClass::from(&weapon.mount)),
    point_defence: point_defense_score(weapon) > 0,
    sand: weapon.has_kind(WeaponType::Sand),
    battery: weapon.has_kind(WeaponType::PointDefense),
  }
}

/// Every range band, nearest first.
pub const BANDS: [Range; 5] = [
  Range::Short,
  Range::Medium,
  Range::Long,
  Range::VeryLong,
  Range::Distant,
];

/// What one ship's guns can do to another at one range, in a round.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct BandOdds {
  pub band: Range,
  /// The best chance any one mount has to hit.
  pub best_chance: f64,
  /// Hull damage expected from every mount that bears, after armour,
  /// penetration and the mount's multiple. Launchers count every missile in
  /// the salvo, before point defence. Ion weapons, which take Power rather
  /// than hull, count nothing here.
  pub expected_damage: f64,
  /// How many mounts can fire at all.
  pub mounts: usize,
  /// Every mount that bears is a launcher.
  pub missiles_only: bool,
  /// Each bearing mount's share of `expected_damage`, by mount index: for
  /// sharing a ship's guns between targets. Not part of any wire format.
  #[serde(skip)]
  pub by_mount: Vec<(usize, f64)>,
}

/// Gives the odds of each total of `dice` six-sided dice. They are worked out
/// once for each number of dice and kept, because weighing a ship's guns asks
/// for the same few many times.
///
/// # Arguments
/// * `dice` - How many dice are rolled.
///
/// # Returns
/// The chance of each total, from 0 to 1, with the total as the index.
fn dice_distribution(dice: u8) -> &'static [f64] {
  static ODDS: [OnceLock<Vec<f64>>; 256] = [const { OnceLock::new() }; 256];
  ODDS[usize::from(dice)].get_or_init(|| {
    (0..dice).fold(vec![1.0], |sums, _| {
      let mut next = vec![0.0; sums.len() + 6];
      for (sum, chance) in sums.iter().enumerate() {
        for face in 1..=6 {
          next[sum + face] += chance / 6.0;
        }
      }
      next
    })
  })
}

/// Expected hull damage from one hit with this effect: the same arithmetic
/// `combat::attack` does, over every way the damage dice can fall. Armour
/// clips low rolls to nothing, which is why this is not the average roll
/// minus armour: a weak gun against a heavy hull is nearly harmless.
///
/// `percent` is the share armour lets through for a weapon that loses a
/// percentage a point (a particle or railgun spinal), and 100 for the rest,
/// which subtract `armour` instead; it is taken with the multiple, as
/// `combat::attack` takes it.
fn expected_hit_damage(dice: &[f64], effect: i32, armour: u32, turret_bonus: u32, multiple: u32, percent: u32) -> f64 {
  dice
    .iter()
    .enumerate()
    .map(|(roll, chance)| {
      #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
      let raw = roll as i32 + effect - i32::try_from(armour).unwrap_or(i32::MAX);
      let through = u32::try_from(raw).unwrap_or(0);
      let damage = if through == 0 {
        0
      } else {
        u64::from(through + turret_bonus) * u64::from(multiple) * u64::from(percent) / 100
      };
      #[allow(clippy::cast_precision_loss)]
      let damage = damage as f64;
      chance * damage
    })
    .sum()
}

/// What `attacker`'s guns can do to `defender` at each range band in a round.
///
/// Built on `combat::attack_terms`, the sum the dice are rolled against, so
/// the odds are the rules' own. `gunnery` is each mount's gunner skill, by
/// mount; a side cannot see an enemy's crew, so for a contact the caller
/// passes what it assumes. `armour` is the defender's, likewise as known.
/// Dodging is not assumed: these are the odds against a ship flying straight.
#[must_use]
pub fn engagement(attacker: &Ship, defender: &Ship, gunnery: &dyn Fn(usize) -> i32, armour: u32) -> Vec<BandOdds> {
  let actual = band_between(attacker, defender);
  #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
  let metres = (attacker.get_position() - defender.get_position())
    .magnitude()
    .clamp(0.0, f64::from(u32::MAX)) as u32;
  BANDS
    .iter()
    .map(|band| {
      let bearing = weapons_that_bear(attacker, *band);
      let mut best_chance: f64 = 0.0;
      let mut expected = 0.0;
      let mut launchers = 0;
      // Mounts that can attack: a spinal bears on a fighter but cannot lay
      // on her (`combat::attack_terms`).
      let mut engaged = 0;
      let mut by_mount = Vec::with_capacity(bearing.len());
      for (index, kind) in &bearing {
        let weapon = &attacker.weapons()[*index];
        let Some(firing) = weapon.firing(*kind) else { continue };
        let Some(profile) = profile_for(*kind, firing.mount)
          .map(|p| p.with_modifiers(*kind, firing.modifiers).on_hull(attacker.design.displacement))
        else {
          continue;
        };
        let situation = AttackSituation {
          hit: HitMods::gunner(gunnery(*index)),
          attacker,
          defender,
          firing: &firing,
          profile: &profile,
          range_band: *band,
          // Where they really are, for the band they are really in.
          distance: (actual == *band).then_some(metres),
          called_shot: false,
        };
        let Some(terms) = attack_terms(&situation, 0, 0) else {
          continue;
        };
        engaged += 1;
        let dm: i32 = terms.iter().map(|(_, value)| value).sum();
        let dice = dice_distribution(profile.damage_dice);
        let percent = profile.armour_through(armour);
        let armour = profile.armour_subtracted(armour);
        let (count, turret_bonus, multiple) = match profile.salvo {
          Some(Salvo::PerGun) => (f64::from(firing.count), 0, 1),
          Some(Salvo::Fixed(missiles)) => (f64::from(missiles), 0, 1),
          None => (
            1.0,
            if matches!(firing.mount, WeaponMount::Turret) {
              (u32::from(firing.count) - 1) * u32::from(profile.damage_dice)
            } else {
              0
            },
            if profile.use_multiple {
              damage_multiple(MountClass::from(firing.mount))
            } else {
              1
            },
          ),
        };
        if profile.salvo.is_some() {
          launchers += 1;
        }
        // Every way two dice can fall for the attack roll.
        let (chance, per_attack) = (2..=12_i32).fold((0.0, 0.0), |(chance, damage), roll| {
          let ways = f64::from(6 - (7 - roll).abs());
          let total = roll + dm;
          if total < STANDARD_ROLL_THRESHOLD {
            return (chance, damage);
          }
          let p = ways / 36.0;
          let hit = if profile.ion {
            0.0
          } else {
            // A missile's Effect adds nothing to its damage (see `combat::attack`).
            let effect = if profile.salvo.is_some() {
              0
            } else {
              total - STANDARD_ROLL_THRESHOLD
            };
            if percent == 0 {
              0.0
            } else {
              expected_hit_damage(dice, effect, armour, turret_bonus, multiple, percent)
            }
          };
          (chance + p, damage + p * hit)
        });
        best_chance = best_chance.max(chance);
        // A battery is one entry and an attack per mount in it.
        let count = count * f64::from(weapon.mounts());
        expected += per_attack * count;
        by_mount.push((*index, per_attack * count));
      }
      BandOdds {
        band: *band,
        best_chance,
        expected_damage: expected,
        mounts: engaged,
        missiles_only: engaged > 0 && launchers == engaged,
        by_mount,
      }
    })
    .collect()
}

/// The chance two dice plus `dm` make the standard 8.
fn chance_of_success(dm: i32) -> f64 {
  (2..=12_i32)
    .filter(|roll| roll + dm >= STANDARD_ROLL_THRESHOLD)
    .map(|roll| f64::from(6 - (7 - roll).abs()) / 36.0)
    .sum()
}

/// How exposed a ship is to one observer, under one posture.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct DetectionOdds {
  pub posture: Posture,
  /// Whether the ship fires this round. Firing gives a ship away.
  pub firing: bool,
  /// The chance the observer finds the ship this round if it does not hold
  /// it already. Assumes the observer is sweeping with active sensors, since
  /// it can switch them on at will.
  pub found: f64,
  /// For an observer that already holds the ship: the chance of slipping
  /// away by opening the range a band. Zero for a ship with no stealth --
  /// only stealth can be lost.
  pub slip_by_opening: f64,
}

/// How exposed `target` is to `observer` this round, for each posture and
/// whether it fires, at its present burn and damage.
///
/// Built on the detection pass's own sum, so the odds are the rules' own.
/// Range does not enter the roll; Distant ends contact outright, so nothing
/// is found there.
#[must_use]
pub fn detection(observer: &Ship, target: &Ship) -> Vec<DetectionOdds> {
  let distant = band_between(observer, target) == Range::Distant;
  [Posture::Silent, Posture::Passive, Posture::Active]
    .into_iter()
    .flat_map(|posture| [false, true].map(|firing| (posture, firing)))
    .map(|(posture, firing)| {
      let mut emissions = emissions_of(target, firing);
      emissions.active_sensors = posture == Posture::Active;
      emissions.transmitting = posture != Posture::Silent;
      let dm: i32 = detection_terms(observer, target, emissions)
        .iter()
        .map(|(_, value)| i32::from(*value))
        .sum();
      let found = if distant { 0.0 } else { chance_of_success(dm) };
      let slip_by_opening = if target.design.stealth.is_some() {
        1.0 - chance_of_success(dm)
      } else {
        0.0
      };
      DetectionOdds {
        posture,
        firing,
        found,
        slip_by_opening,
      }
    })
    .collect()
}

/// A plan that arrives at `distance` from a ship, matching her velocity.
///
/// Her burn is used if this ship has contact on her, as the pilot's console
/// does: a blip's thrust is not known, so a course to one assumes she holds
/// her velocity (FAQ, "a course can be plotted toward a ship with no
/// contact").
fn rendezvous(bodies: &[Body], own: &Ship, target: &Ship, distance: f64, thrust: f64) -> FlightPlan {
  let burn = own.detects(target).then_some(target.plan.first().0);
  rendezvous_with(bodies, own, target, distance, thrust, burn)
}

/// How far out from a body's centre, in its radii, a ship going round it aims
/// to pass.
const ROUND_A_BODY: f64 = 2.0;

/// A course among `bodies`, as [`plot_course`] plots one where there are
/// none: planned with what her drive has left once it holds her against
/// their pull, and round a body that the straight course would meet.
///
/// Going round is a course to a point beside the body, on the side the
/// straight course passes it, moving with the body and on toward where she
/// is bound. The course is plotted again every round, so once she is past
/// the body the straight one is clear and she takes it.
#[allow(clippy::too_many_arguments)]
fn course_among(
  bodies: &[Body], start: Vec3, velocity: Vec3, thrust: f64, end: Vec3, end_velocity: Vec3,
  target_velocity: Option<Vec3>, target_burn: Option<Vec3>,
) -> FlightPathResult {
  if bodies.is_empty() {
    return plot_course(start, velocity, thrust, end, end_velocity, target_velocity, target_burn);
  }
  let (course, pull) =
    gravity::plot_course_among(bodies, start, velocity, thrust, end, end_velocity, target_velocity, target_burn);
  let Some(body) = pull
    .and_then(|pull| pull.impact)
    .and_then(|name| bodies.iter().find(|body| body.name == name))
  else {
    return course;
  };
  // Where the straight line comes nearest the body, pushed out to a safe
  // distance from it.
  let line = end - start;
  let along = if line.magnitude2() > 0.0 {
    ((body.position - start).dot(line) / line.magnitude2()).clamp(0.0, 1.0)
  } else {
    0.0
  };
  let aside = start + line * along - body.position;
  let aside = if aside.magnitude() > 1.0 {
    aside.normalize()
  } else {
    // Straight through the middle: any way round is as good as another.
    let any = line.cross(Vec3::unit_y());
    if any.magnitude() > 1.0 {
      any.normalize()
    } else {
      Vec3::unit_x()
    }
  };
  let clear = body.radius * ROUND_A_BODY;
  let beside = body.position + aside * clear;
  let onward = end - beside;
  // Fast enough to be on her way, slow enough to turn within the room she
  // leaves the body.
  let passing = if onward.magnitude() > 1.0 {
    onward.normalize_to((thrust * clear).sqrt())
  } else {
    Vec3::zero()
  };
  gravity::plot_course_among(
    bodies,
    start,
    velocity,
    thrust,
    beside,
    body.velocity + passing,
    Some(body.velocity),
    body.bending(),
  )
  .0
}

/// `plan`, unless flying it would take her into a body within the turns the
/// safeties look ahead: then the way out of it her own computer would take,
/// a stop above the body if there is time and a burn straight away if not.
/// `None` is the plan she already has.
fn keep_clear(bodies: &[Body], own: &Ship, plan: Option<FlightPlan>, thrust: f64) -> Option<FlightPlan> {
  if bodies.is_empty() || thrust <= 0.0 {
    return plan;
  }
  let (position, velocity) = (own.get_position(), own.get_velocity());
  let flying = plan.as_ref().unwrap_or(&own.plan);
  let Some(body) = gravity::plan_impact(bodies, position, velocity, flying, thrust, gravity::ASSIGN_LOOKAHEAD)
    .and_then(|name| bodies.iter().find(|body| body.name == name))
  else {
    return plan;
  };
  Some(gravity::avoid(bodies, body, position, velocity, thrust).plan().clone())
}

/// A rendezvous, given what is known of the target's burn.
///
/// The computer assumes a burn goes on for the whole course. Against a ship
/// burning as hard as this one can, that leaves no rendezvous, and the
/// computer falls back to a pursuit that never brakes: ships closing at
/// hundreds of km/s and flashing through the fight. So if her burn gives only
/// a pursuit, plot against her velocity instead -- a course that burns, turns
/// and brakes, which every round's re-plot then corrects for her burn, as a
/// navigator would.
fn rendezvous_with(
  bodies: &[Body], own: &Ship, target: &Ship, distance: f64, thrust: f64, burn: Option<Vec3>,
) -> FlightPlan {
  let start = own.get_position();
  let aim = target.get_position();
  let line = aim - start;
  let end = if line.magnitude() > distance && distance > 0.0 {
    aim - line.normalize() * distance
  } else if distance > 0.0 {
    // Already inside: hold station at the same bearing, further out.
    aim
      - (if line.magnitude() > 0.0 {
        line.normalize()
      } else {
        Vec3::unit_x()
      }) * distance
  } else {
    aim
  };
  let plot = |burn: Option<Vec3>| {
    course_among(
      bodies,
      start,
      own.get_velocity(),
      thrust,
      end,
      target.get_velocity(),
      Some(target.get_velocity()),
      burn,
    )
  };
  let course = plot(burn);
  if burn.is_some() && course.mode != PathMode::Intercept {
    return plot(None).plan;
  }
  course.plan
}

/// The whole drive, in G: what the pilot can burn plus what she holds back
/// now to dodge and to steady the guns.
fn whole_drive(own: &Ship) -> u8 {
  own.max_acceleration() + own.get_dodge_thrust() + u8::from(own.get_assist_gunners())
}

/// The acceleration a helm order may use, in m/s²: the drive less the G
/// `reserve`d for the round's dodge and gunner assist, or less than that if
/// the commander capped it.
fn helm_thrust(own: &Ship, cap: Option<f64>, reserve: u8) -> f64 {
  let drive = f64::from(whole_drive(own).saturating_sub(reserve));
  G * cap.map_or(drive, |cap| cap.clamp(0.0, drive))
}

/// Whether any of the ship's guns reaches an enemy she has contact on.
///
/// A ship with nothing in reach cannot fight this round, so every G she
/// holds back is a G not spent on getting into the fight, or out of it.
fn anything_in_reach(world: &Entities, own: &Ship) -> bool {
  own
    .contacts
    .iter()
    .filter_map(|name| world.ships.get(name))
    .filter(|ship| own.team.is_none() || ship.team != own.team)
    .any(|ship| !weapons_that_bear(own, band_between(own, ship)).is_empty())
}

/// What is coming at a ship this round, as her pilot judges it: how many
/// attacks will be rolled against her, and the hull they are expected to
/// take if she does not dodge.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Incoming {
  pub attacks: u32,
  pub damage: f64,
}

/// The fire a ship can expect this round: the missiles that will reach her
/// before it ends, and the guns of every enemy she has contact on that reach
/// her where she is. A gunner she cannot see is assumed to have Gunnery 1,
/// and a missile its smart DM of +1 and no lock; the small-craft DM and her
/// Evade software count against both, since they are hers.
#[must_use]
pub fn incoming(world: &Entities, own: &Ship) -> Incoming {
  let name = own.get_name();
  let armour = own.get_current_armor();
  let evade = i32::from(own.running_level(SoftwareKind::Evade).unwrap_or(0));

  // A salvo arrives this round if it can close the gap within the round at
  // its full acceleration on top of its closing speed.
  let missiles: u32 = world
    .missiles
    .values()
    .filter(|missile| missile.target == name)
    .filter(|missile| {
      let gap = (own.get_position() - missile.get_position()).magnitude();
      let closing =
        (missile.get_velocity() - own.get_velocity()).dot((own.get_position() - missile.get_position()).normalize());
      let reach =
        closing.max(0.0) * DELTA_TIME_F64 + 0.5 * missile.max_acceleration() * DELTA_TIME_F64 * DELTA_TIME_F64;
      gap <= reach
    })
    .map(|missile| u32::from(missile.count))
    .sum();
  let missile_hit = chance_of_success(1 + crate::combat::small_craft_dm(own.design.displacement) - evade);
  let missile_damage = profile_for(WeaponType::Missile, &WeaponMount::Turret).map_or(0.0, |profile| {
    missile_hit * expected_hit_damage(dice_distribution(profile.damage_dice), 0, armour, 0, 1, 100)
  });

  let (guns, gun_damage) = world
    .ships
    .values()
    .filter(|enemy| own.contacts.iter().any(|contact| contact == enemy.get_name()))
    .filter(|enemy| own.team.is_none() || enemy.team != own.team)
    .fold((0_u32, 0.0), |(guns, damage), enemy| {
      let band = band_between(enemy, own);
      let direct: Vec<(usize, WeaponType)> = weapons_that_bear(enemy, band)
        .into_iter()
        .filter(|(_, kind)| !matches!(kind, WeaponType::Missile | WeaponType::Torpedo))
        .collect();
      let shots: u32 = direct
        .iter()
        .map(|(index, kind)| {
          let weapon = &enemy.weapons()[*index];
          let count = weapon.guns.iter().filter(|gun| gun.kind == *kind).count();
          u32::try_from(count).unwrap_or(u32::MAX) * u32::from(weapon.mounts())
        })
        .sum();
      let odds = engagement(enemy, own, &|_| 1, armour);
      let expected: f64 = odds.iter().find(|odds| odds.band == band).map_or(0.0, |odds| {
        odds
          .by_mount
          .iter()
          .filter(|(index, _)| direct.iter().any(|(mount, _)| mount == index))
          .map(|(_, damage)| damage)
          .sum()
      });
      (guns + shots, damage + expected)
    });

  Incoming {
    attacks: missiles + guns,
    damage: f64::from(missiles) * missile_damage + gun_damage,
  }
}

/// How much of her drive a pilot closing on the enemy keeps back to dodge,
/// with `chosen` the reserve her commander asked for, if any (see
/// "a pilot closing under fire", FAQ.md). With nothing coming she keeps nothing back
/// and closes with the whole drive. Under fire she keeps at least half the
/// drive for the burn and dodges with the rest, a G for each attack coming;
/// but if the fire would otherwise destroy her -- its expected damage is all
/// the hull she has left -- the dodge comes first, a G for each attack, up to
/// the whole drive. A commander's reserve is held within those limits: never
/// more than the burn allows, never less than survival needs.
#[must_use]
pub fn closing_dodge(incoming: Incoming, hull: u32, drive: u8, chosen: Option<u8>) -> u8 {
  if incoming.attacks == 0 {
    return 0;
  }
  let wanted = u8::try_from(incoming.attacks).unwrap_or(u8::MAX).min(drive);
  let dying = incoming.damage >= f64::from(hull);
  let (floor, cap) = if dying { (wanted, drive) } else { (0, drive / 2) };
  chosen.unwrap_or(wanted).clamp(floor, cap.max(floor))
}

/// Whether this helm order means running: burning straight away from a ship.
/// `OpenRange` always does; `HoldRange` does when she will be inside the
/// band's near edge next round.
fn running(world: &Entities, own: &Ship, helm: &Helm) -> bool {
  match helm {
    Helm::OpenRange { .. } => true,
    Helm::HoldRange { target, band } => world.ships.get(target).is_some_and(|target| {
      let (near, _) = band_edges(*band);
      let line = own.get_position() - target.get_position();
      let drift = own.get_velocity() - target.get_velocity();
      let next = (line + drift * DELTA_TIME_F64).magnitude();
      near > 0.0 && next.min(line.magnitude()) < near * 1.1
    }),
    _ => false,
  }
}

/// The plan a helm order gives her this round, `None` for the plan she has:
/// plotted among the planets, and never one that flies her into one.
fn helm_plan(
  world: &Entities, own: &Ship, helm: &Helm, cap: Option<f64>, reserve: u8,
) -> Result<Option<FlightPlan>, String> {
  let bodies = world.bodies_now();
  let plan = helm_course(world, &bodies, own, helm, cap, reserve)?;
  // Keeping off the ground comes before a commander's cap on her thrust.
  let drive = G * f64::from(whole_drive(own).saturating_sub(reserve));
  Ok(keep_clear(&bodies, own, plan, drive))
}

fn helm_course(
  world: &Entities, bodies: &[Body], own: &Ship, helm: &Helm, cap: Option<f64>, reserve: u8,
) -> Result<Option<FlightPlan>, String> {
  let thrust = helm_thrust(own, cap, reserve);
  if thrust <= 0.0 && !matches!(helm, Helm::Hold) {
    // Capped at nothing: coast.
    return Ok(Some(FlightPlan::new((Vec3::zero(), DEFAULT_ACCEL_DURATION).into(), None)));
  }
  let ship = |name: &str| -> Result<Ship, String> {
    world.ships.get(name).cloned().ok_or_else(|| format!("no ship named {name}"))
  };
  Ok(match helm {
    Helm::Hold => None,
    Helm::Intercept { target, band } => Some(rendezvous(bodies, own, &ship(target)?, aim_point(*band), thrust)),
    Helm::HoldRange { target, band } => {
      let target = ship(target)?;
      let (near, far) = band_edges(*band);
      let now = (own.get_position() - target.get_position()).magnitude();
      // Where the range will be next round if neither burns. If she will
      // be inside the band's near edge, a rendezvous is always a round
      // behind a ship coming on: burn straight away until the range opens,
      // as a pilot would, and match her only once it has.
      let line = own.get_position() - target.get_position();
      if running(world, own, helm) {
        let direction = if line.magnitude() > 0.0 {
          line.normalize()
        } else {
          Vec3::unit_x()
        };
        return Ok(Some(FlightPlan::new((direction * thrust, DEFAULT_ACCEL_DURATION).into(), None)));
      }
      // Where we are, if that is inside the band with room to spare;
      // otherwise the band's aim point.
      let keep = if now > near * 1.1 && now < far * 0.9 {
        now
      } else {
        aim_point(*band)
      };
      Some(rendezvous(bodies, own, &target, keep, thrust))
    }
    Helm::OpenRange { target } => {
      let away = own.get_position() - ship(target)?.get_position();
      let direction = if away.magnitude() > 0.0 {
        away.normalize()
      } else {
        Vec3::unit_x()
      };
      let accel = direction * thrust;
      Some(FlightPlan::new((accel, DEFAULT_ACCEL_DURATION).into(), None))
    }
    Helm::Station { position } => {
      let end = Vec3::new(position[0], position[1], position[2]);
      Some(
        course_among(
          bodies,
          own.get_position(),
          own.get_velocity(),
          thrust,
          end,
          Vec3::zero(),
          None,
          None,
        )
        .plan,
      )
    }
    Helm::Follow {
      guide,
      guide_helm,
      guide_cap,
    } => Some(follow_plan(world, own, &ship(guide)?, guide_helm, *guide_cap, thrust)?),
  })
}

/// A follower's course: the guide's own, while in station; a rendezvous back
/// to her otherwise.
fn follow_plan(
  world: &Entities, own: &Ship, guide: &Ship, guide_helm: &Helm, guide_cap: Option<f64>, thrust: f64,
) -> Result<FlightPlan, String> {
  if matches!(guide_helm, Helm::Follow { .. }) {
    return Err(format!("{} cannot guide while following", guide.get_name()));
  }
  // The guide's course this round, worked out as her own order will be.
  // The guide's course this round, with the reserve she holds now: her own
  // orders may change it, but a follower cannot know that.
  let guide_reserve = guide.get_dodge_thrust() + u8::from(guide.get_assist_gunners());
  let course = helm_plan(world, guide, guide_helm, guide_cap, guide_reserve)?.unwrap_or_else(|| guide.plan.clone());
  let (_, short) = band_edges(Range::Short);
  let apart = (own.get_position() - guide.get_position()).magnitude();
  let drift = (own.get_velocity() - guide.get_velocity()).magnitude() * DELTA_TIME_F64;
  // Matched: close by and drifting less than a kilometre a round. Only then
  // is copying her course enough; any more drift and copying carries it
  // forward round after round until it takes her out of station, so a
  // follower keeps making small corrections for as long as she is not quite
  // matched -- with whatever thrust is spare, however little.
  if apart <= short && drift <= 1_000.0 {
    // In station: fly her course, no harder than this ship can.
    let scale = |accel: Vec3| {
      let magnitude = accel.magnitude();
      if magnitude > thrust && magnitude > 0.0 {
        accel * (thrust / magnitude)
      } else {
        accel
      }
    };
    let first = (scale(course.first().0), course.first().1);
    let second = course.second().as_ref().map(|leg| (scale(leg.0), leg.1));
    return Ok(FlightPlan::new(first.into(), second.map(Into::into)));
  }
  // Out of station: close on her in her own frame. She is burning, and a
  // rendezvous plotted in the system's frame has to allow for that burn for
  // the whole course -- which the computer cannot always do, and a course that
  // leaves it out is a round's burn wrong every round, so the follower swings
  // through her guide and out the other side. In her frame she is standing
  // still: fly her burn, plus a rendezvous with a point beside her made with
  // the thrust left over. The guide is held a G below the slowest of her
  // squadron, so there is always some.
  let burn = course.first().0;
  // Exactly what is left over, so the plan is one she can fly: planning
  // with more than she has undershoots every round, and she never closes.
  let spare = (thrust - burn.magnitude()).max(G / 100.0);
  let offset = own.get_position() - guide.get_position();
  let beside = if offset.magnitude() > 0.0 {
    offset.normalize() * (short / 2.0)
  } else {
    Vec3::unit_x() * (short / 2.0)
  };
  let correction = plot_course(
    offset,
    own.get_velocity() - guide.get_velocity(),
    spare,
    beside,
    Vec3::zero(),
    None,
    None,
  )
  .plan;
  // The correction spread evenly over the round: the same change of
  // velocity by the round's end, and never a part of the round left
  // coasting. A rendezvous with the thrust left over can finish inside a
  // round, and a plan holds only two legs, so flying it as plotted left the
  // follower coasting for the rest of the round while her guide burned on.
  // Re-plotted every round, so the averaging costs nothing over time.
  let round = DELTA_TIME_F64;
  // Leg durations are seconds, far inside f64's exact range.
  #[allow(clippy::cast_precision_loss)]
  let first_time = (correction.first().1 as f64).min(round);
  #[allow(clippy::cast_precision_loss)]
  let second_time = correction
    .second()
    .as_ref()
    .map_or(0.0, |leg| (leg.1 as f64).min(round - first_time));
  let nudge = (correction.first().0 * first_time
    + correction.second().as_ref().map_or(Vec3::zero(), |leg| leg.0) * second_time)
    / round;
  let scale = |accel: Vec3| {
    if accel.magnitude() > thrust && accel.magnitude() > 0.0 {
      accel * (thrust / accel.magnitude())
    } else {
      accel
    }
  };
  // If the guide turns this round -- her first leg ends inside it -- turn
  // with her: a follower still flying her old burn after she has turned is
  // off by twice her thrust for the rest of the round.
  match &course.second() {
    Some(then) if course.first().1 < DELTA_TIME_ROUND => Ok(FlightPlan::new(
      (scale(burn + nudge), course.first().1).into(),
      Some((scale(then.0 + nudge), DEFAULT_ACCEL_DURATION).into()),
    )),
    // The nudge for this round only, then the guide's burn: if no fresh
    // order comes next round -- the model fails to answer -- she flies on
    // with her guide rather than nudging for ever.
    _ => Ok(FlightPlan::new(
      (scale(burn + nudge), DELTA_TIME_ROUND).into(),
      Some((scale(burn), course.first().1.saturating_sub(DELTA_TIME_ROUND).max(1)).into()),
    )),
  }
}

/// A round, in whole seconds.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
const DELTA_TIME_ROUND: u64 = DELTA_TIME_F64 as u64;

fn emissions(ship: &str, posture: Posture) -> RequestMsg {
  let (active, transmitting, handoff) = match posture {
    Posture::Silent => (false, false, false),
    Posture::Passive => (false, true, true),
    Posture::Active => (true, true, true),
  };
  RequestMsg::SetShipEmissions(SetShipEmissions {
    ship_name: ship.to_string(),
    active_sensors: Some(active),
    transmitting: Some(transmitting),
    handoff_sensors: Some(handoff),
  })
}

fn sensor_action(verb: &SensorVerb, operator: usize) -> ShipAction {
  match verb {
    SensorVerb::Lock { target } => ShipAction::SensorLock {
      target: target.clone(),
      operator,
    },
    SensorVerb::BreakLock { target } => ShipAction::BreakSensorLock {
      target: target.clone(),
      operator,
    },
    SensorVerb::JamMissiles => ShipAction::JamMissiles { operator },
    SensorVerb::JamComms { target } => ShipAction::JamComms {
      target: target.clone(),
      operator,
    },
  }
}

fn engineer_action(own: &Ship, verb: &EngineerVerb, engineer: usize) -> Option<ShipAction> {
  match verb {
    EngineerVerb::Repair { priority } => {
      // The worst-damaged system on the list; ties go to the earlier one.
      let worst = priority
        .iter()
        .filter(|system| system.repairable())
        .map(|system| (own.crit_level[*system as usize], *system))
        .filter(|(level, _)| *level > 0)
        .fold(None::<(u8, ShipSystem)>, |best, candidate| match best {
          Some(best) if best.0 >= candidate.0 => Some(best),
          _ => Some(candidate),
        })?;
      Some(ShipAction::Repair {
        system: worst.1,
        engineer,
      })
    }
    EngineerVerb::OverloadDrive => Some(ShipAction::OverloadDrive { engineer }),
    EngineerVerb::Jump => Some(ShipAction::Jump { engineer }),
    EngineerVerb::Power { system, online } => Some(ShipAction::SetPower {
      system: *system,
      online: *online,
      engineer,
    }),
    EngineerVerb::OverloadPlant => Some(ShipAction::OverloadPlant { engineer }),
  }
}

/// The helm's and the pilot's requests: the pilot's reserve first, then the
/// plan sized to what that reserve leaves, then the software.
///
/// The reserve goes first because the game checks a plan against the drive
/// less the reserve in force when the plan arrives, and at the round's end
/// cuts any burn the reserve set after it no longer leaves room for -- a cut
/// made in silence, with the ship coasting while her crew believe she burns.
fn helm_requests(world: &Entities, own: &Ship, ship_name: &str, intent: &Intent) -> Result<Vec<RequestMsg>, String> {
  let mut requests = Vec::new();
  let drive = whole_drive(own);
  // Running means the whole drive: a pilot told to get away does not keep
  // a G back to dodge or to steady the guns. So does a ship under way with
  // nothing in reach of her guns: she cannot fight this round, and every G
  // held back is a G not spent closing, or getting clear.
  let under_way = !matches!(intent.helm, Helm::Hold);
  let fleeing = running(world, own, &intent.helm);
  let closing = !intent.keep_dodge && !fleeing && under_way && !anything_in_reach(world, own);
  // Closing under fire: what she keeps back depends on what is coming
  // (`closing_dodge`), not on whether her own guns reach yet.
  let closing_reserve = closing
    .then(|| closing_dodge(incoming(world, own), own.current_hull, drive, intent.evade))
    .map(|dodge| dodge.min(drive.saturating_sub(intent.least_burn)))
    .filter(|g| *g > 0);
  let run = !intent.keep_dodge && closing_reserve.is_none() && (fleeing || closing);
  let intent = &Intent {
    evade: closing_reserve.or(intent.evade),
    ..intent.clone()
  };
  let reserve = if run {
    let mut pilot = SetPilotActions::new(ship_name);
    pilot.dodge_thrust = Some(0);
    pilot.assist_gunners = Some(false);
    requests.push(RequestMsg::SetPilotActions(pilot));
    0
  } else {
    let dodge = intent.evade.map(|thrust| thrust.min(drive));
    // Assisting the gunners takes a G of its own. A dodge that keeps the
    // whole drive leaves none, and the game would refuse the pair and keep
    // the old dodge, so the dodge wins. So does the least she is to burn.
    let dodging = dodge.unwrap_or_else(|| own.get_dodge_thrust());
    let assist = intent
      .assist_gunners
      .map(|assist| assist && dodging.saturating_add(intent.least_burn) < drive);
    if dodge.is_some() || assist.is_some() {
      let mut pilot = SetPilotActions::new(ship_name);
      pilot.dodge_thrust = dodge;
      pilot.assist_gunners = assist;
      requests.push(RequestMsg::SetPilotActions(pilot));
    }
    dodging + u8::from(assist.unwrap_or_else(|| own.get_assist_gunners()))
  };
  if let Some(plan) = helm_plan(world, own, &intent.helm, intent.max_thrust, reserve)? {
    requests.push(RequestMsg::SetPlan(SetPlanMsg {
      name: ship_name.to_string(),
      plan,
    }));
  }
  requests.extend(software_requests(own, ship_name, &intent.software));

  Ok(requests)
}

/// The requests that carry out one ship's intent for the round.
///
/// Fire orders name only mounts that can reach their target; a target that is
/// not in this ship's contacts is not fired on, since its gunners could not
/// pick it. Sensor and engineering orders beyond the crew aboard are dropped.
///
/// # Errors
/// Returns an error if the ship, or a ship its helm order names, does not
/// exist.
pub fn orders(world: &Entities, ship_name: &str, intent: &Intent) -> Result<Vec<RequestMsg>, String> {
  let own = world
    .ships
    .get(ship_name)
    .cloned()
    .ok_or_else(|| format!("no ship named {ship_name}"))?;
  let mut requests = Vec::new();

  // A message of its own, so that the orders withdrawn do not count against
  // the number she may be given.
  if intent.start_afresh {
    requests.push(RequestMsg::ModifyActions(vec![(
      ship_name.to_string(),
      vec![ShipAction::ClearActions],
    )]));
  }
  if let Some(posture) = intent.posture {
    requests.push(emissions(ship_name, posture));
  }
  // A craft going home flies to her carrier, whatever else she was told.
  let flight = resolve_flight(world, &own, intent);
  let homing = homing_intent(world, &own, intent, flight.as_ref());
  let intent = homing.as_ref().unwrap_or(intent);
  requests.extend(helm_requests(world, &own, ship_name, intent)?);

  let mut actions = flight_actions(world, &own, flight.as_ref());
  // Who fires best depends on what the pilot does this round, not last.
  let own = with_helm_orders(own, &requests);
  let mut committed = std::collections::HashSet::new();
  // Reloads first. Spare gunners take them in order, and a mount whose own
  // gunner reloads it is spoken for: it neither fires nor defends.
  let mut reload: Vec<usize> = Vec::new();
  for weapon_id in intent.reload.clone().unwrap_or_else(|| reloads(world, &own, intent)) {
    if own.can_reload(weapon_id, None) && !reload.contains(&weapon_id) {
      reload.push(weapon_id);
    }
  }
  committed.extend(reload.iter().skip(own.spare_gunners()).copied());
  actions.extend(reload.iter().map(|&weapon_id| ShipAction::ReloadAction {
    weapon_id,
    warhead: None,
  }));
  // Defence next: a mount on point defence is spoken for before any fire
  // order can claim it.
  actions.extend(defence_actions(world, &own, intent, &mut committed));
  for engage in &intent.fire {
    if !own.contacts.contains(&engage.target) {
      continue;
    }
    let Some(target) = world.ships.get(&engage.target) else {
      continue;
    };
    let range = band_between(&own, target);
    // A called shot is only offered at Short range, as the gunner's console
    // offers it; further out the gun fires as an ordinary shot.
    let called = engage.called.filter(|_| range == Range::Short);
    for (weapon_id, kind) in weapons_that_bear(&own, range) {
      let chosen =
        (engage.weapons.is_empty() || engage.weapons.contains(&weapon_id)) && can_engage(&own, weapon_id, kind, target);
      // A mount fires once a round, at whoever asked for it first.
      if chosen && committed.insert(weapon_id) {
        actions.push(ShipAction::FireAction {
          weapon_id,
          target: engage.target.clone(),
          called_shot_system: called,
          firing_kind: Some(kind),
          salvo_size: None,
          warhead: None,
          fire_control_dm: 0,
          computer_fired: false,
        });
      }
    }
  }
  let operators = own.get_crew().sensor_operators().max(1);
  actions.extend(
    intent
      .sensors
      .iter()
      .take(operators)
      .enumerate()
      .map(|(operator, verb)| sensor_action(verb, operator)),
  );
  let engineers = own.get_crew().engineers().len().max(1);
  actions.extend(
    intent
      .engineering
      .iter()
      .take(engineers)
      .enumerate()
      .filter_map(|(engineer, verb)| engineer_action(&own, verb, engineer)),
  );
  actions.extend(
    intent
      .computer_repair
      .iter()
      .filter(|system| system.repairable() && own.crit_level[**system as usize] > 0)
      .map(|system| ShipAction::ComputerRepair { system: *system }),
  );
  if !intent.boosts.is_empty() && own.get_crew().get_leadership() > 0 {
    requests.push(RequestMsg::CaptainAction(CaptainActionMsg {
      ship_name: ship_name.to_string(),
    }));
    actions.push(ShipAction::LeadershipCheck {
      boosts: intent.boosts.iter().map(|boost| boost_target(ship_name, boost)).collect(),
    });
  }
  spend_fire_control(&own, &mut actions);
  if !actions.is_empty() {
    requests.push(RequestMsg::ModifyActions(vec![(ship_name.to_string(), actions)]));
  }
  Ok(requests)
}

/// Gives a ship as she will be once her helm orders are carried out.
///
/// # Arguments
/// * `ship` - The ship before the orders.
/// * `requests` - Her requests for the round, in order. Only the pilot's
///   actions and the plan are used.
///
/// # Returns
/// The ship with those orders on her. One the game would refuse is left out,
/// as the game leaves it out.
fn with_helm_orders(mut ship: Ship, requests: &[RequestMsg]) -> Ship {
  for request in requests {
    let refused = if let RequestMsg::SetPilotActions(pilot) = request {
      ship
        .set_pilot_actions(pilot.dodge_thrust, pilot.assist_gunners)
        .map_err(|error| error.get_msg())
    } else if let RequestMsg::SetPlan(plan) = request {
      ship.set_flight_plan(&plan.plan)
    } else {
      Ok(())
    };
    if let Err(why) = refused {
      debug!(
        "(Tactics.with_helm_orders) An order for {} would be refused: {why}",
        ship.get_name()
      );
    }
  }
  ship
}

/// The point-defence orders for a round: the mounts `intent` names, or the
/// crews' own choice ([`crew_point_defence`]) when it names none, does not
/// say that none is meant, and the crews' rule is in force ([`set_crews_defend`]). Each mount taken is added to `committed`, so no
/// fire order can claim it.
fn defence_actions(
  world: &Entities, own: &Ship, intent: &Intent, committed: &mut std::collections::HashSet<usize>,
) -> Vec<ShipAction> {
  let crews = CREWS_DEFEND.load(std::sync::atomic::Ordering::Relaxed);
  let defend = if intent.defend.is_empty() && !intent.defend_as_ordered && crews {
    crew_point_defence(world, own, intent)
  } else {
    intent.defend.clone()
  };
  defend
    .into_iter()
    .filter(|&weapon_id| {
      own
        .weapons()
        .get(weapon_id)
        .is_some_and(|weapon| point_defense_score(weapon) > 0)
        && committed.insert(weapon_id)
    })
    .map(|weapon_id| ShipAction::PointDefenseAction {
      weapon_id,
      protecting: None,
    })
    .collect()
}

/// Whether mount `weapon_id`, firing `kind`, can be laid on `target` at all,
/// beyond bearing on her: a spinal mount cannot attack a ship under 2,000
/// tons that manoeuvred last round (High Guard p. 34), nor fire with its
/// rounds spent. Left out, a spinal stays free for a target it can hit.
fn can_engage(own: &Ship, weapon_id: usize, kind: WeaponType, target: &Ship) -> bool {
  if own.get_weapon(weapon_id).mount.spinal_multiple().is_none() {
    return true;
  }
  let loaded = !crate::ship::spinal_uses_rounds(kind) || own.magazine.rounds > 0;
  spinal_can_lay_on(target.design.displacement, target.held_still) && loaded
}

/// Whether a spinal mount can be laid on a ship of `displacement` tons at
/// all: not under 2,000 tons unless she held still last round (High Guard
/// p. 34). The rule `combat::attack_terms` applies, for those that must know
/// it before firing.
#[must_use]
pub fn spinal_can_lay_on(displacement: u32, held_still: bool) -> bool {
  crate::rules_tables::spinal_size_dm(displacement).is_some() || held_still
}

/// The mounts `intent`'s fire orders would use, each with the gun it fires:
/// the first engagement to claim a mount has it, as [`orders`] gives them.
fn engaged_mounts(world: &Entities, own: &Ship, intent: &Intent) -> Vec<(usize, WeaponType)> {
  let mut engaged: Vec<(usize, WeaponType)> = Vec::new();
  for engage in &intent.fire {
    if !own.contacts.contains(&engage.target) {
      continue;
    }
    let Some(target) = world.ships.get(&engage.target) else {
      continue;
    };
    let range = band_between(own, target);
    for (weapon_id, kind) in weapons_that_bear(own, range) {
      let chosen =
        (engage.weapons.is_empty() || engage.weapons.contains(&weapon_id)) && can_engage(own, weapon_id, kind, target);
      if chosen && engaged.iter().all(|(id, _)| *id != weapon_id) {
        engaged.push((weapon_id, kind));
      }
    }
  }
  engaged
}

/// Whether the crews' point-defence rule ([`crew_point_defence`]) is in
/// force in this process. On in the game; a training run that wants a
/// network to learn point defence on its own, with nothing deciding it
/// behind its back, turns it off for every ship.
static CREWS_DEFEND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Turn the crews' point-defence rule on or off for every ship in this
/// process. See [`CREWS_DEFEND`].
pub fn set_crews_defend(on: bool) {
  CREWS_DEFEND.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The chance a missile that is not shot down hits, as the crews reckon it
/// when weighing point defence. They cannot see the firer's crew or software;
/// a typical salvo rolls about 2D+1 against 8 (Smart, a lock, the target's
/// Evade), which hits two times in three.
const MISSILE_HIT_GUESS: f64 = 0.65;

/// How many missiles one point-defence check is expected to stop, with
/// `bonus` on the 2D roll: its Effect, and at least one on any success, as
/// `combat::roll_point_defense_checks` counts them.
fn expected_stops(bonus: i32) -> f64 {
  dice_distribution(2)
    .iter()
    .enumerate()
    .map(|(roll, chance)| {
      let effect = i32::try_from(roll).unwrap_or(i32::MAX) + bonus - STANDARD_ROLL_THRESHOLD;
      if effect >= 0 {
        chance * f64::from(effect.max(1))
      } else {
        0.0
      }
    })
    .sum()
}

/// Which laser turrets the crews put on point defence, when a commander
/// leaves it to them.
///
/// Nothing while no missile is in flight at the ship. Otherwise each laser
/// turret is weighed: the hull it would save by defending -- the missiles its
/// check is expected to stop, as many as are still coming, at what a missile
/// that gets through is expected to do against this ship's armour -- against
/// the hull it would take off its target this round, as `engagement` reckons
/// it. The turrets worth least on attack are considered first, so a turret
/// with no target in reach, or one whose hits cannot get through the enemy's
/// armour, defends before one doing real damage.
///
/// A salvo launched this round from Medium or closer arrives this round
/// unseen, so it is not counted; the crews defend against what is already
/// coming.
#[must_use]
pub fn crew_point_defence(world: &Entities, own: &Ship, intent: &Intent) -> Vec<usize> {
  let name = own.get_name();
  let inbound: u32 = world
    .missiles
    .values()
    .filter(|missile| missile.target == name)
    .map(|missile| u32::from(missile.count))
    .sum();
  if inbound == 0 {
    return Vec::new();
  }
  let missile_damage = profile_for(WeaponType::Missile, &WeaponMount::Turret).map_or(0.0, |profile| {
    MISSILE_HIT_GUESS
      * expected_hit_damage(dice_distribution(profile.damage_dice), 0, own.get_current_armor(), 0, 1, 100)
  });

  // What each mount would do on attack this round, against the target the
  // fire orders would give it.
  let mut attack: std::collections::HashMap<usize, f64> = std::collections::HashMap::new();
  for engage in &intent.fire {
    if !own.contacts.contains(&engage.target) {
      continue;
    }
    let Some(target) = world.ships.get(&engage.target) else {
      continue;
    };
    let band = band_between(own, target);
    let odds = engagement(own, target, &|index| own.expected_gunnery(index), target.get_current_armor());
    let Some(here) = odds.iter().find(|odds| odds.band == band) else {
      continue;
    };
    for (index, damage) in &here.by_mount {
      let wanted = engage.weapons.is_empty() || engage.weapons.contains(index);
      if wanted {
        attack.entry(*index).or_insert(*damage);
      }
    }
  }

  let mut turrets: Vec<(usize, f64, f64)> = own
    .weapons()
    .iter()
    .enumerate()
    .filter(|(index, weapon)| {
      let card = mount_card(weapon);
      card.point_defence
        && !card.battery
        && own.active_weapons.get(*index).copied().unwrap_or(false)
        && own.get_crew().has_gunner(*index)
    })
    .map(|(index, weapon)| {
      let bonus = i32::from(point_defense_score(weapon)) - 1
        + i32::from(own.get_crew().get_gunnery(index))
        + i32::from(own.crew_dm());
      (index, attack.get(&index).copied().unwrap_or(0.0), expected_stops(bonus))
    })
    .collect();
  turrets.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));

  let mut coming = f64::from(inbound);
  let mut defend = Vec::new();
  for (index, on_attack, stops) in turrets {
    if coming <= 0.0 {
      break;
    }
    if stops.min(coming) * missile_damage > on_attack {
      defend.push(index);
      coming -= stops;
    }
  }
  defend
}

/// Which mounts to reload this round, when a commander leaves it to tactics.
///
/// While spare gunners are free, every launcher and sandcaster below its load,
/// emptiest first: it costs the mount nothing. With none free, a mount's own
/// gunner reloads only where that gives up nothing worth having: an empty
/// launcher or sandcaster, or a partly empty one with nothing to fire on (for
/// sand, no fight this round). A mixed mount -- a rack beside a laser -- is
/// reloaded only when the rest of it has no target.
#[must_use]
pub fn reloads(world: &Entities, own: &Ship, intent: &Intent) -> Vec<usize> {
  let mut candidates: Vec<(usize, f64)> = (0..own.weapons().len())
    .filter(|&weapon_id| own.active_weapons.get(weapon_id).copied().unwrap_or(true) && own.can_reload(weapon_id, None))
    .map(|weapon_id| {
      let held = own.loaded(weapon_id);
      let full = own.capacity(weapon_id);
      let munitions = |load: Magazine| load.of(WeaponType::Missile) + load.of(WeaponType::Torpedo) + load.sand;
      let share = f64::from(munitions(held)) / f64::from(munitions(full).max(1));
      (weapon_id, share)
    })
    .collect();
  candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
  let spares = own.spare_gunners();
  let engaged = engaged_mounts(world, own, intent);
  let fighting = !engaged.is_empty();
  candidates
    .into_iter()
    .enumerate()
    .filter(|&(place, (weapon_id, _))| {
      if place < spares {
        return true;
      }
      if intent.defend.contains(&weapon_id) {
        return false;
      }
      let weapon = own.get_weapon(weapon_id);
      let held = own.loaded(weapon_id);
      let using = engaged.iter().find(|(id, _)| *id == weapon_id).map(|(_, kind)| *kind);
      let mixed = weapon.guns.iter().any(|gun| !uses_munitions(gun.kind));
      match using {
        // The other gun of a mixed mount has a target: keep it firing.
        Some(kind) if !uses_munitions(kind) => false,
        // A launcher with a target is reloaded only once it is empty.
        Some(kind) => held.of(kind) == 0,
        // Sand is a reaction, wanted whenever there is a fight.
        None if !mixed && weapon.has_kind(WeaponType::Sand) && fighting => held.sand == 0,
        None => true,
      }
    })
    .map(|(_, (weapon_id, _))| weapon_id)
    .collect()
}

/// Whether `own` has an enemy in contact within `band`: a contact on another
/// team (any contact, for a ship on no team) that close by true position.
fn enemy_within(world: &Entities, own: &Ship, band: Range) -> bool {
  own
    .contacts
    .iter()
    .filter_map(|name| world.ships.get(name))
    .any(|ship| (own.team.is_none() || ship.team != own.team) && band_between(own, ship) <= band)
}

/// The guns a ship attacks with.
fn attacking_kinds(ship: &Ship) -> Vec<WeaponType> {
  ship
    .weapons()
    .iter()
    .flat_map(Weapon::kinds)
    .filter(|kind| offensive(*kind))
    .collect()
}

/// Whether the ship's launchers have nothing left to fire: she has one, and
/// neither her mounts nor her stores hold a missile or a torpedo. A ship
/// with no launcher is never spent, whatever else she carries.
#[must_use]
pub fn loads_spent(ship: &Ship) -> bool {
  let aboard = ship.aboard();
  attacking_kinds(ship).iter().any(|kind| uses_munitions(*kind))
    && aboard.of(WeaponType::Missile) == 0
    && aboard.of(WeaponType::Torpedo) == 0
}

/// Whether `carrier`'s stores hold anything `craft`'s mounts could take.
fn can_rearm(carrier: &Ship, craft: &Ship) -> bool {
  let capacity = (0..craft.weapons().len()).fold(Magazine::default(), |sum, mount| sum.plus(craft.capacity(mount)));
  !carrier.magazine.fill(capacity).is_empty()
}

/// Whether the ship can do nothing out there: her launchers are spent and
/// she has no other gun.
fn nothing_to_fight_with(ship: &Ship) -> bool {
  loads_spent(ship) && attacking_kinds(ship).iter().all(|kind| uses_munitions(*kind))
}

/// Whether `ship` is about to jump: Jump Control is running, or this
/// round's orders start it or make the jump.
fn leaving(ship: &Ship, intent: &Intent) -> bool {
  ship.running_level(SoftwareKind::JumpControl).is_some()
    || intent.engineering.iter().any(|verb| matches!(verb, EngineerVerb::Jump))
    || intent
      .software
      .iter()
      .any(|order| order.running && order.program == SoftwareKind::JumpControl)
}

/// The craft aboard `carrier` fit to launch, wing by wing: not already in
/// a flight operation, not waiting on the stores to rearm her, and with
/// something to fight with. In squadron order, then by name, so a round's
/// launches come from one wing before the next.
#[must_use]
pub fn ready_craft(carrier: &Ship) -> Vec<String> {
  let mut ready: Vec<(String, String)> = carrier
    .embarked
    .iter()
    .enumerate()
    .filter(|(index, craft)| {
      !carrier.in_flight_op(craft.get_name()) && !carrier.craft_wants_rearming(*index) && !nothing_to_fight_with(craft)
    })
    .map(|(_, craft)| (craft.squadron.clone().unwrap_or_default(), craft.get_name().to_string()))
    .collect();
  ready.sort();
  ready.into_iter().map(|(_, name)| name).collect()
}

/// The crews' own flight operation, when a commander gives none.
///
/// A carrier with craft aboard launches them when an enemy is in contact
/// within Very Long, unless she is pinned or about to jump. A craft goes
/// home when her launchers are spent and her carrier can refill them, when
/// no enemy is in contact at all, or when her carrier is about to jump; a
/// craft already being taken in (pinned) is left to it. Otherwise nothing.
#[must_use]
pub fn flight(world: &Entities, own: &Ship, intent: &Intent) -> Option<Flight> {
  if let Some(carrier) = own.carrier.as_ref().filter(|name| world.ships.contains_key(*name)) {
    if own.pinned {
      return None;
    }
    let home = {
      let home = &world.ships[carrier];
      (loads_spent(own) && can_rearm(home, own))
        || !enemy_within(world, own, Range::Distant)
        || home.running_level(SoftwareKind::JumpControl).is_some()
    };
    return home.then(|| Flight::Land {
      carrier: carrier.clone(),
    });
  }
  if own.embarked.is_empty() || own.pinned || leaving(own, intent) {
    return None;
  }
  enemy_within(world, own, Range::VeryLong).then_some(Flight::Launch {
    craft: Vec::new(),
    count: None,
  })
}

/// A carrier burning harder than this is not taking craft aboard: the
/// landing check is DM-1 per G she spends (HG p. 104), so a craft waits on
/// station until she eases off.
const LANDING_CARRIER_G: f64 = 1.0;

/// Whether `own` is in a position to land on `carrier` at the round's end
/// if neither burns: within Short and inside the velocity limit now.
fn on_the_approach(own: &Ship, carrier: &Ship) -> bool {
  let closing = (own.get_velocity() - carrier.get_velocity()).magnitude();
  band_between(own, carrier) <= Range::Short && closing <= crate::flight::landing_velocity_limit(own.current_maneuver)
}

/// The squadron whose turn it is to land on `carrier`: of her craft on the
/// approach, the first squadron by name (a craft in none counts as her own).
/// The landing check loses a point for every other craft coming in that is
/// not of the same squadron (HG p. 104), so the wings take turns.
fn wing_landing_now(world: &Entities, carrier_name: &str, carrier: &Ship) -> Option<String> {
  world
    .ships
    .values()
    .filter(|ship| ship.carrier.as_deref() == Some(carrier_name) && on_the_approach(ship, carrier))
    .map(wing_key)
    .min()
}

fn wing_key(ship: &Ship) -> String {
  ship.squadron.clone().unwrap_or_else(|| ship.get_name().to_string())
}

/// `intent` with the helm closing on the carrier and matching her velocity,
/// for a craft going home to one that is still there -- coasting once she is
/// on the approach, since every G she spends counts against the landing
/// check; `None` otherwise.
fn homing_intent(world: &Entities, own: &Ship, intent: &Intent, flight: Option<&Flight>) -> Option<Intent> {
  match flight {
    Some(Flight::Land { carrier }) => world.ships.get(carrier).map(|home| Intent {
      helm: Helm::Intercept {
        target: carrier.clone(),
        band: Range::Short,
      },
      max_thrust: on_the_approach(own, home).then_some(0.0),
      ..intent.clone()
    }),
    _ => None,
  }
}

/// The flight operation `intent` means: the commander's own, or the crews'.
/// A craft told to hold still goes home once her launchers are spent and
/// her carrier can refill them: rearming is the crews' cycle, not an order.
fn resolve_flight(world: &Entities, own: &Ship, intent: &Intent) -> Option<Flight> {
  match &intent.flight {
    Some(Flight::Hold) if loads_spent(own) => own
      .carrier
      .as_ref()
      .and_then(|name| world.ships.get(name))
      .filter(|home| can_rearm(home, own))
      .and(own.carrier.clone())
      .map(|carrier| Flight::Land { carrier }),
    Some(flight) => Some(flight.clone()),
    None => flight(world, own, intent),
  }
}

/// The actions a flight operation needs this round: the carrier's *Launch*
/// of the craft the tubes can take; a craft's *Land* once she is on the
/// approach (within Short, matched), her carrier is not burning hard --
/// since a check made under a heavy burn fails and damages both ships --
/// and it is her wing's turn; and
/// for a craft not going home, the withdrawal of any *Land* she had
/// standing, since the engine keeps one until she is aboard.
fn flight_actions(world: &Entities, own: &Ship, flight: Option<&Flight>) -> Vec<ShipAction> {
  match flight {
    Some(Flight::Launch { craft, count }) => {
      let chosen = launch_list(own, craft, *count);
      if chosen.is_empty() {
        Vec::new()
      } else {
        vec![ShipAction::Launch { craft: chosen }]
      }
    }
    Some(Flight::Land { carrier }) => world
      .ships
      .get(carrier)
      .filter(|home| {
        on_the_approach(own, home)
          && home.plan.first().0.magnitude() <= LANDING_CARRIER_G * G
          && wing_landing_now(world, carrier, home).as_ref() == Some(&wing_key(own))
      })
      .map(|_| ShipAction::Land {
        carrier: carrier.clone(),
      })
      .into_iter()
      .collect(),
    _ if own.carrier.is_some() => vec![ShipAction::ClearLand],
    _ => Vec::new(),
  }
}

/// The craft a *Launch* names this round: those asked for that are aboard
/// and not already on their way out (every ready craft when none are
/// named), the first `count`, and no more than the tubes release in a round
/// when she has tubes for them.
fn launch_list(own: &Ship, named: &[String], count: Option<u32>) -> Vec<String> {
  let mut chosen: Vec<String> = if named.is_empty() {
    ready_craft(own)
  } else {
    let mut seen = std::collections::HashSet::new();
    named
      .iter()
      .filter(|name| own.craft_aboard(name).is_some() && !own.in_flight_op(name) && seen.insert(name.as_str()))
      .cloned()
      .collect()
  };
  let rate = chosen
    .iter()
    .filter_map(|name| own.craft_aboard(name))
    .map(|craft| own.launch_per_round(craft.design.displacement))
    .max()
    .unwrap_or(0);
  let limit = match (count, rate) {
    (Some(count), 0) => count,
    (Some(count), rate) => count.min(rate),
    (None, 0) => u32::MAX,
    (None, rate) => rate,
  };
  chosen.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
  chosen
}

/// Start and stop programs: stops first, so the bandwidth is free for what
/// starts. Each names the package of that kind aboard at its highest level.
fn software_requests(own: &Ship, ship_name: &str, orders: &[SoftwareOrder]) -> Vec<RequestMsg> {
  let mut requests = Vec::new();
  // Software: stops first, so the bandwidth is free for what starts.
  let mut software: Vec<&SoftwareOrder> = orders.iter().collect();
  software.sort_by_key(|order| order.running);
  for order in software {
    // The package aboard of that kind, at its highest level.
    let Some(package) = own
      .software
      .iter()
      .filter(|package| package.kind == order.program)
      .max_by_key(|package| package.level)
    else {
      continue;
    };
    requests.push(RequestMsg::SetSoftwareRunning(SetSoftwareRunning {
      ship_name: ship_name.to_string(),
      software: *package,
      running: order.running,
    }));
  }
  requests
}

fn boost_target(ship: &str, boost: &Boost) -> BoostTarget {
  let ship = ship.to_string();
  match boost {
    Boost::Fire { mount } => BoostTarget::Fire {
      ship,
      weapon_id: *mount,
    },
    Boost::PointDefence { mount } => BoostTarget::PointDefense {
      ship,
      weapon_id: *mount,
    },
    Boost::Sensor { operator } => BoostTarget::Sensor {
      ship,
      operator: *operator,
    },
    Boost::Engineer { engineer } => BoostTarget::Engineer {
      ship,
      engineer: *engineer,
    },
    Boost::Dodge => BoostTarget::Evade { ship },
    Boost::AssistGunners => BoostTarget::AssistGunner { ship },
    Boost::Detection { target } => BoostTarget::Detection {
      ship,
      target: target.clone(),
    },
  }
}

/// Spend the Fire Control program's points as to-hit DMs, spread over this
/// round's fire orders: a point each, round robin, until they run out. The
/// console lets a gunner choose; a commander would not want to.
fn spend_fire_control(own: &Ship, actions: &mut [ShipAction]) {
  let mut pool = own.running_level(SoftwareKind::FireControl).unwrap_or(0);
  // The computer fires the mounts nobody is at, for a point each. Fixed
  // mounts are left to the pilot, who can fire all of them, unless the DM for
  // also flying makes the computer the better shot. Of the mounts the points
  // don't stretch to, the pilot takes a turret or the fixed mounts.
  for action in actions.iter_mut() {
    if let ShipAction::FireAction {
      weapon_id,
      computer_fired,
      ..
    } = action
    {
      if pool > 0
        && !own.get_crew().has_gunner(*weapon_id)
        && (own.pilot_guns(*weapon_id) != Some(PilotGuns::Fixed) || own.expected_gunnery(*weapon_id) < 0)
      {
        *computer_fired = true;
        pool -= 1;
      }
    }
  }
  let firing = actions
    .iter()
    .filter(|action| matches!(action, ShipAction::FireAction { .. }))
    .count();
  if firing == 0 {
    return;
  }
  while pool > 0 {
    let before = pool;
    for action in actions.iter_mut() {
      if let ShipAction::FireAction { fire_control_dm, .. } = action {
        if pool > 0 {
          *fire_control_dm += 1;
          pool -= 1;
        }
      }
    }
    if pool == before {
      break;
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::ship::{config_test_ship_templates, get_ship_template};
  use std::sync::Arc;

  const KM: f64 = 1000.0;

  /// A Buccaneer (three pulse turrets and a sandcaster, thrust 3) at the
  /// origin, holding contact on a second Buccaneer `distance` metres off.
  async fn two_ships(distance: f64) -> Entities {
    config_test_ship_templates().await;
    let design = get_ship_template("Buccaneer").unwrap();
    let mut world = Entities::new();
    world.add_ship("Hunter".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    world.add_ship(
      "Quarry".to_string(),
      Vec3::new(distance, 0.0, 0.0),
      Vec3::new(0.0, 1000.0, 0.0),
      &design,
      None,
      None,
    );
    world.ships.get_mut("Hunter").unwrap().contacts = vec!["Quarry".to_string()];
    world
  }

  /// The plan among a ship's requests.
  fn plan_of(requests: &[RequestMsg]) -> FlightPlan {
    requests
      .iter()
      .find_map(|request| match request {
        RequestMsg::SetPlan(plan) => Some(plan.plan.clone()),
        _ => None,
      })
      .unwrap_or_else(|| panic!("expected a plan, got {requests:?}"))
  }

  fn hunter(world: &Entities) -> Ship {
    world.ships["Hunter"].clone()
  }

  fn fire_actions(requests: &[RequestMsg]) -> Vec<ShipAction> {
    requests
      .iter()
      .filter_map(|request| match request {
        RequestMsg::ModifyActions(list) => Some(list[0].1.clone()),
        _ => None,
      })
      .flatten()
      .collect()
  }

  /// Two Patrol Corvettes `distance` metres apart: pulse turrets at mounts 1
  /// and 2, triple-rack turrets at 3 and 4, and `gunners` at the guns.
  async fn corvettes(distance: f64, gunners: usize) -> Entities {
    config_test_ship_templates().await;
    let design = get_ship_template("Patrol Corvette - Type T").unwrap();
    let mut crew = crate::crew::Crew::new();
    (0..gunners).for_each(|_| crew.add_gunnery(1));
    let mut world = Entities::new();
    world.add_ship("Hunter".to_string(), Vec3::zero(), Vec3::zero(), &design, Some(crew), None);
    world.add_ship(
      "Quarry".to_string(),
      Vec3::new(distance, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    world.ships.get_mut("Hunter").unwrap().contacts = vec!["Quarry".to_string()];
    world
  }

  fn set_racks(world: &mut Entities, loads: [u32; 2]) {
    let hunter = world.ships.get_mut("Hunter").unwrap();
    hunter.loaded[2].missiles = loads[0];
    hunter.loaded[3].missiles = loads[1];
  }

  fn engage_quarry() -> Intent {
    Intent {
      fire: vec![Engage {
        target: "Quarry".to_string(),
        ..Engage::default()
      }],
      ..Intent::default()
    }
  }

  fn reloads_of(actions: &[ShipAction]) -> Vec<usize> {
    actions
      .iter()
      .filter_map(|action| match action {
        ShipAction::ReloadAction { weapon_id, .. } => Some(*weapon_id),
        _ => None,
      })
      .collect()
  }

  fn fired(actions: &[ShipAction]) -> Vec<usize> {
    actions
      .iter()
      .filter_map(|action| match action {
        ShipAction::FireAction { weapon_id, .. } => Some(*weapon_id),
        _ => None,
      })
      .collect()
  }

  /// A spare gunner reloads for free, so it goes to the emptiest rack, and
  /// both racks still fire. A rack with no spare for it and missiles left
  /// keeps firing.
  #[tokio::test]
  async fn a_spare_gunner_reloads_the_emptiest_rack() {
    let mut world = corvettes(50_000.0 * KM, 5).await;
    set_racks(&mut world, [6, 3]);
    let actions = fire_actions(&orders(&world, "Hunter", &engage_quarry()).unwrap());
    assert_eq!(reloads_of(&actions), vec![3]);
    assert_eq!(fired(&actions), vec![2, 3], "both racks bear at Very Long; the lasers do not");
  }

  /// With no spare, an empty rack is reloaded by its own gunner and does not
  /// fire; a part-full one with a target fires.
  #[tokio::test]
  async fn with_no_spare_only_an_empty_rack_with_a_target_is_reloaded() {
    let mut world = corvettes(50_000.0 * KM, 4).await;
    set_racks(&mut world, [0, 6]);
    let actions = fire_actions(&orders(&world, "Hunter", &engage_quarry()).unwrap());
    assert_eq!(reloads_of(&actions), vec![2]);
    assert_eq!(fired(&actions), vec![3]);

    // With nothing to shoot at, a part-full rack is topped up too.
    let actions = fire_actions(&orders(&world, "Hunter", &Intent::default()).unwrap());
    assert_eq!(reloads_of(&actions), vec![2, 3]);
  }

  /// A mixed turret -- a rack beside two lasers -- is not reloaded while its
  /// lasers have a target, even with the rack empty; with no target it is.
  #[tokio::test]
  async fn a_mixed_turret_reloads_only_when_its_lasers_have_no_target() {
    let mut world = corvettes(5.0 * KM, 1).await;
    {
      let hunter = world.ships.get_mut("Hunter").unwrap();
      let mixed = Weapon {
        armoured: false,
        mount: WeaponMount::Turret,
        guns: vec![
          crate::ship::Gun::new(WeaponType::Pulse),
          crate::ship::Gun::new(WeaponType::Pulse),
          crate::ship::Gun::new(WeaponType::Missile),
        ],
        count: 1,
      };
      hunter.set_weapons(Some(vec![mixed]));
      hunter.fixup_current_values();
      hunter.loaded[0].missiles = 0;
      hunter.magazine.missiles = 20;
    }
    let actions = fire_actions(&orders(&world, "Hunter", &engage_quarry()).unwrap());
    assert_eq!(reloads_of(&actions), Vec::<usize>::new());
    assert_eq!(fired(&actions), vec![0], "the lasers fire");
    let actions = fire_actions(&orders(&world, "Hunter", &Intent::default()).unwrap());
    assert_eq!(reloads_of(&actions), vec![0]);
  }

  /// A commander that names its reloads gets them, and a mount it names
  /// beyond the spares is left out of the fire it would otherwise join.
  #[tokio::test]
  async fn named_reloads_are_carried_out() {
    let mut world = corvettes(50_000.0 * KM, 4).await;
    set_racks(&mut world, [6, 6]);
    let intent = Intent {
      reload: Some(vec![3, 3, 0]),
      ..engage_quarry()
    };
    let actions = fire_actions(&orders(&world, "Hunter", &intent).unwrap());
    assert_eq!(reloads_of(&actions), vec![3], "a full laser and a repeat are dropped");
    assert_eq!(fired(&actions), vec![2]);
    let intent = Intent {
      reload: Some(vec![]),
      ..engage_quarry()
    };
    assert_eq!(fired(&fire_actions(&orders(&world, "Hunter", &intent).unwrap())), vec![2, 3]);
  }

  #[test]
  fn aim_points_sit_inside_their_bands() {
    for band in [
      Range::Short,
      Range::Medium,
      Range::Long,
      Range::VeryLong,
      Range::Distant,
    ] {
      assert_eq!(band_at(aim_point(band)), band, "{band:?}");
    }
    assert_eq!(band_at(1_000.0 * KM), Range::Short);
    assert_eq!(band_at(30_000.0 * KM), Range::VeryLong);
    assert_eq!(band_at(1.0e12), Range::Distant);
  }

  #[tokio::test]
  async fn only_guns_that_reach_bear_and_sand_never_does() {
    let world = two_ships(20_000.0 * KM).await;
    let own = hunter(&world);
    assert_eq!(
      weapons_that_bear(&own, Range::Long),
      vec![(0, WeaponType::Pulse), (1, WeaponType::Pulse), (2, WeaponType::Pulse)]
    );
    assert!(weapons_that_bear(&own, Range::VeryLong).is_empty(), "pulse lasers stop at Long");
  }

  /// A ship told to stop firing keeps last round's shots unless she starts
  /// afresh, since the server holds fire orders until they are replaced.
  #[tokio::test]
  async fn starting_afresh_withdraws_what_was_queued() {
    let mut world = corvettes(3.0e7, 4).await;
    let give = |world: &mut Entities, intent: &Intent| {
      for request in orders(world, "Hunter", intent).unwrap() {
        if let RequestMsg::ModifyActions(actions) = request {
          world.merge_actions(actions).unwrap();
        }
      }
      world
        .actions
        .iter()
        .filter(|(ship, _)| ship == "Hunter")
        .flat_map(|(_, actions)| fired(actions))
        .count()
    };
    let shots = give(&mut world, &engage_quarry());
    assert!(shots > 0, "she fires on the quarry");
    assert_eq!(give(&mut world, &Intent::default()), shots, "the old shots stand");
    let afresh = Intent {
      start_afresh: true,
      ..Intent::default()
    };
    assert_eq!(give(&mut world, &afresh), 0, "no shots left");
    let again = Intent {
      start_afresh: true,
      ..engage_quarry()
    };
    assert_eq!(give(&mut world, &again), shots, "her new orders stand");
  }

  /// Jump Control is switched on for the jump, and Evade switched off to make
  /// room, in one round: the stop goes out before the start.
  #[tokio::test]
  async fn software_orders_stop_before_they_start() {
    let world = two_ships(5_000.0 * KM).await;
    let intent = Intent {
      software: vec![
        SoftwareOrder {
          program: SoftwareKind::JumpControl,
          running: true,
        },
        SoftwareOrder {
          program: SoftwareKind::Manoeuvre,
          running: false,
        },
      ],
      engineering: vec![EngineerVerb::Jump],
      ..Intent::default()
    };
    let requests = orders(&world, "Hunter", &intent).unwrap();
    let changes: Vec<(SoftwareKind, bool)> = requests
      .iter()
      .filter_map(|request| match request {
        RequestMsg::SetSoftwareRunning(change) => Some((change.software.kind, change.running)),
        _ => None,
      })
      .collect();
    assert_eq!(
      changes,
      vec![(SoftwareKind::Manoeuvre, false), (SoftwareKind::JumpControl, true)],
      "{requests:?}"
    );
    assert_eq!(
      fire_actions(&requests),
      vec![ShipAction::Jump { engineer: 0 }],
      "the jump itself is the engineer's action"
    );
  }

  /// A captain with boosts rolls and queues them; the pilot can assist; the
  /// engineer can shut a mount down.
  #[tokio::test]
  async fn captain_pilot_and_power_orders() {
    let mut world = two_ships(5_000.0 * KM).await;
    world
      .ships
      .get_mut("Hunter")
      .unwrap()
      .get_crew_mut()
      .set_skill(crate::crew::Skills::Leadership, 2);
    let intent = Intent {
      assist_gunners: Some(true),
      boosts: vec![Boost::Fire { mount: 0 }, Boost::Dodge],
      engineering: vec![EngineerVerb::Power {
        system: PowerSystem::Weapon(2),
        online: false,
      }],
      ..Intent::default()
    };
    let requests = orders(&world, "Hunter", &intent).unwrap();
    assert!(
      requests.iter().any(|r| matches!(r, RequestMsg::CaptainAction(_))),
      "{requests:?}"
    );
    assert!(requests
      .iter()
      .any(|r| matches!(r, RequestMsg::SetPilotActions(p) if p.assist_gunners == Some(true))));
    let actions = fire_actions(&requests);
    assert!(actions.contains(&ShipAction::SetPower {
      system: PowerSystem::Weapon(2),
      online: false,
      engineer: 0
    }));
    assert!(actions
      .iter()
      .any(|a| matches!(a, ShipAction::LeadershipCheck { boosts } if boosts.len() == 2)));
  }

  /// A laser turret on point defence is spoken for: it defends and does not
  /// fire, even if a fire order would have used it.
  #[tokio::test]
  async fn a_mount_on_point_defence_does_not_fire() {
    let world = two_ships(5_000.0 * KM).await;
    let intent = Intent {
      defend: vec![0, 3, 9],
      fire: vec![Engage {
        target: "Quarry".to_string(),
        ..Engage::default()
      }],
      ..Intent::default()
    };
    let actions = fire_actions(&orders(&world, "Hunter", &intent).unwrap());
    let defending: Vec<usize> = actions
      .iter()
      .filter_map(|action| match action {
        ShipAction::PointDefenseAction { weapon_id, .. } => Some(*weapon_id),
        _ => None,
      })
      .collect();
    let firing: Vec<usize> = actions
      .iter()
      .filter_map(|action| match action {
        ShipAction::FireAction { weapon_id, .. } => Some(*weapon_id),
        _ => None,
      })
      .collect();
    assert_eq!(
      defending,
      vec![0],
      "the pulse turret defends; the sandcaster (3) cannot, 9 does not exist"
    );
    assert_eq!(firing, vec![1, 2]);
  }

  /// The point-defence orders among a ship's requests, by mount.
  fn defending(requests: &[RequestMsg]) -> Vec<usize> {
    fire_actions(requests)
      .iter()
      .filter_map(|action| match action {
        ShipAction::PointDefenseAction { weapon_id, .. } => Some(*weapon_id),
        _ => None,
      })
      .collect()
  }

  /// `count` missiles in flight from the Quarry at the Hunter.
  fn missiles_at_hunter(world: &mut Entities, count: u16) {
    world
      .launch_missile(
        "Quarry",
        "Hunter",
        Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 1),
        count,
      )
      .unwrap();
  }

  /// Closing under fire: nothing coming, the whole drive burns;
  /// under fire, at least half of it still burns and the rest dodges, a G an
  /// attack; about to be destroyed, the dodge comes first.
  #[test]
  fn a_pilot_closing_under_fire_keeps_half_the_drive_to_burn() {
    let fire = |attacks, damage| Incoming { attacks, damage };
    assert_eq!(closing_dodge(Incoming::default(), 8, 8, None), 0, "nothing coming");
    assert_eq!(closing_dodge(fire(3, 2.0), 8, 8, None), 3, "a G an attack");
    assert_eq!(closing_dodge(fire(6, 2.0), 8, 8, None), 4, "half the drive still burns");
    assert_eq!(closing_dodge(fire(6, 9.0), 8, 8, None), 6, "about to die: dodge first");
    assert_eq!(closing_dodge(fire(12, 9.0), 8, 8, None), 8, "up to the whole drive");
    // A commander's reserve, held within the same limits.
    assert_eq!(closing_dodge(fire(6, 2.0), 8, 8, Some(7)), 4, "not more than the burn allows");
    assert_eq!(closing_dodge(fire(6, 2.0), 8, 8, Some(1)), 1, "less, if she chooses");
    assert_eq!(
      closing_dodge(fire(6, 9.0), 8, 8, Some(1)),
      6,
      "but not less than survival needs"
    );
  }

  /// A ship under way that expects to be destroyed dodges with her whole
  /// drive, unless she is to leave some of it for the helm.
  #[tokio::test]
  async fn the_least_burn_outlasts_a_dodge_for_survival() {
    let mut world = two_ships(5_000.0 * KM).await;
    missiles_at_hunter(&mut world, 12);
    let hunter = world.ships.get_mut("Hunter").unwrap();
    hunter.current_hull = 1;
    let mut unarmed = (*hunter.design).clone();
    unarmed.weapons.clear();
    hunter.design = Arc::new(unarmed);
    let drive = hunter.max_acceleration();
    let burn = |least_burn: u8| {
      let intent = Intent {
        helm: Helm::Station {
          position: [1.0e12, 0.0, 0.0],
        },
        evade: Some(1),
        assist_gunners: Some(true),
        least_burn,
        ..Intent::default()
      };
      let requests = orders(&world, "Hunter", &intent).unwrap();
      let dodge = requests.iter().find_map(|request| match request {
        RequestMsg::SetPilotActions(pilot) => pilot.dodge_thrust,
        _ => None,
      });
      (dodge, plan_of(&requests).first().0.magnitude() / G)
    };
    let (dodge, thrust) = burn(0);
    assert_eq!(dodge, Some(drive));
    assert!(thrust < 0.01, "nothing left to burn, not {thrust} G");
    let (dodge, thrust) = burn(1);
    assert_eq!(dodge, Some(drive - 1));
    assert!((thrust - 1.0).abs() < 0.01, "1 G, not {thrust} G");
  }

  /// The Quarry's guns that reach count against the Hunter, and so does a
  /// salvo close enough to strike this round; far out, neither does.
  #[tokio::test]
  async fn only_the_fire_that_lands_this_round_is_incoming() {
    let mut world = two_ships(5_000.0 * KM).await;
    let hunter = |world: &Entities| world.ships["Hunter"].clone();
    let guns = incoming(&world, &hunter(&world));
    assert!(
      guns.attacks > 0 && guns.damage > 0.0,
      "the Quarry's guns reach at 5,000 km: {guns:?}"
    );
    missiles_at_hunter(&mut world, 6);
    let near = incoming(&world, &hunter(&world));
    assert_eq!(near.attacks, guns.attacks + 6, "and a salvo 5,000 km out lands this round");
    assert!(near.damage > guns.damage);

    let mut world = two_ships(60_000.0 * KM).await;
    missiles_at_hunter(&mut world, 6);
    assert_eq!(
      incoming(&world, &hunter(&world)).attacks,
      0,
      "60,000 km out, nothing reaches this round"
    );
  }

  /// Left to the crews, laser turrets stay on the attack while nothing is
  /// coming, and go on point defence once missiles are in flight at the ship
  /// and they have nothing better to do -- only as many as the salvo needs.
  #[tokio::test]
  async fn the_crews_put_idle_lasers_on_point_defence_against_what_is_coming() {
    let mut world = two_ships(5_000.0 * KM).await;
    assert_eq!(
      defending(&orders(&world, "Hunter", &Intent::default()).unwrap()),
      Vec::<usize>::new(),
      "no missiles, no point defence"
    );

    missiles_at_hunter(&mut world, 12);
    assert_eq!(
      defending(&orders(&world, "Hunter", &Intent::default()).unwrap()),
      vec![0, 1, 2],
      "a dozen missiles and nothing to shoot at: every pulse turret defends"
    );

    let mut world = two_ships(5_000.0 * KM).await;
    missiles_at_hunter(&mut world, 1);
    assert_eq!(
      defending(&orders(&world, "Hunter", &Intent::default()).unwrap()).len(),
      1,
      "one missile needs one turret"
    );
  }

  /// A commander that decides point defence itself gets exactly what it
  /// ordered, nothing at all included.
  #[tokio::test]
  async fn defend_as_ordered_leaves_the_crews_out_of_it() {
    let mut world = two_ships(5_000.0 * KM).await;
    missiles_at_hunter(&mut world, 12);
    let none = Intent {
      defend_as_ordered: true,
      ..Intent::default()
    };
    assert_eq!(defending(&orders(&world, "Hunter", &none).unwrap()), Vec::<usize>::new());
    let one = Intent {
      defend: vec![2],
      defend_as_ordered: true,
      ..Intent::default()
    };
    assert_eq!(defending(&orders(&world, "Hunter", &one).unwrap()), vec![2]);
  }

  /// A turret doing real damage keeps shooting when defending would save
  /// less than it takes off the enemy; one that cannot hurt her defends.
  #[tokio::test]
  async fn a_turret_that_hurts_the_enemy_keeps_shooting_at_a_lone_missile() {
    let mut world = two_ships(5_000.0 * KM).await;
    missiles_at_hunter(&mut world, 1);
    let fire = Intent {
      fire: vec![Engage {
        target: "Quarry".to_string(),
        ..Engage::default()
      }],
      ..Intent::default()
    };
    let hunter = hunter(&world);
    let quarry = world.ships["Quarry"].clone();
    let gunnery = |index: usize| i32::from(hunter.get_crew().get_gunnery(index));
    let odds = engagement(&hunter, &quarry, &gunnery, quarry.get_current_armor());
    let medium = odds.iter().find(|odds| odds.band == Range::Medium).unwrap();
    let on_attack = medium.by_mount.iter().find(|(index, _)| *index == 0).unwrap().1;
    let bonus = i32::from(point_defense_score(&hunter.weapons()[0])) - 1 + gunnery(0);
    let saved = expected_stops(bonus).min(1.0)
      * MISSILE_HIT_GUESS
      * expected_hit_damage(dice_distribution(4), 0, hunter.get_current_armor(), 0, 1, 100);
    let defended = defending(&orders(&world, "Hunter", &fire).unwrap());
    assert_eq!(
      defended.is_empty(),
      saved <= on_attack,
      "defends only if a lone missile is worth more ({saved:.2}) than the turret's shot ({on_attack:.2})"
    );

    // Armour the target past anything a pulse laser can do: now the turret
    // is worth nothing on attack, and one defends.
    world.ships.get_mut("Quarry").unwrap().current_armor = 40;
    assert_eq!(defending(&orders(&world, "Hunter", &fire).unwrap()).len(), 1);
  }

  #[tokio::test]
  async fn a_mount_card_knows_a_barbette_from_a_turret() {
    config_test_ship_templates().await;
    let executor = ship_of("HMS Executor", 0.0);
    let barbette = mount_card(&executor.weapons()[0]);
    let (kind, profile) = barbette.attack.unwrap();
    assert_eq!((kind, profile.damage_dice, barbette.multiple), (WeaponType::Particle, 4, 3));
    assert!(!barbette.point_defence, "a barbette cannot track a missile");
    let turret = mount_card(&executor.weapons()[1]);
    assert_eq!(turret.attack.map(|(kind, _)| kind), Some(WeaponType::Missile));
    assert!(
      turret.sand && !turret.point_defence,
      "missiles and sand: no laser to defend with"
    );
  }

  #[tokio::test]
  async fn a_called_shot_is_only_called_at_short_range() {
    let world = two_ships(5_000.0 * KM).await;
    let intent = Intent {
      fire: vec![Engage {
        target: "Quarry".to_string(),
        weapons: vec![0],
        called: Some(ShipSystem::Maneuver),
      }],
      ..Intent::default()
    };
    match &fire_actions(&orders(&world, "Hunter", &intent).unwrap())[..] {
      [ShipAction::FireAction { called_shot_system, .. }] => {
        assert_eq!(*called_shot_system, None, "Medium range: the gun fires, but not a called shot");
      }
      other => panic!("expected one fire action, got {other:?}"),
    }
  }

  #[tokio::test]
  async fn engage_fires_each_mount_once_and_only_at_contacts() {
    let world = two_ships(1_000.0 * KM).await;
    let intent = Intent {
      fire: vec![
        Engage {
          target: "Quarry".to_string(),
          weapons: vec![0, 1],
          called: Some(ShipSystem::Maneuver),
        },
        // Everything else, at the same ship: only mount 2 is left.
        Engage {
          target: "Quarry".to_string(),
          ..Engage::default()
        },
        // Not a contact: nobody aboard can pick it.
        Engage {
          target: "Ghost".to_string(),
          ..Engage::default()
        },
      ],
      ..Intent::default()
    };
    let actions = fire_actions(&orders(&world, "Hunter", &intent).unwrap());
    let fired: Vec<(usize, Option<ShipSystem>)> = actions
      .iter()
      .filter_map(|action| match action {
        ShipAction::FireAction {
          weapon_id,
          called_shot_system,
          ..
        } => Some((*weapon_id, *called_shot_system)),
        _ => None,
      })
      .collect();
    assert_eq!(
      fired,
      vec![
        (0, Some(ShipSystem::Maneuver)),
        (1, Some(ShipSystem::Maneuver)),
        (2, None)
      ]
    );
  }

  #[tokio::test]
  async fn a_target_out_of_reach_is_not_fired_on() {
    let world = two_ships(40_000.0 * KM).await;
    let intent = Intent {
      fire: vec![Engage {
        target: "Quarry".to_string(),
        ..Engage::default()
      }],
      ..Intent::default()
    };
    assert!(orders(&world, "Hunter", &intent).unwrap().is_empty());
  }

  #[tokio::test]
  async fn silence_turns_everything_off() {
    let world = two_ships(5_000.0 * KM).await;
    let intent = Intent {
      posture: Some(Posture::Silent),
      ..Intent::default()
    };
    match &orders(&world, "Hunter", &intent).unwrap()[..] {
      [RequestMsg::SetShipEmissions(emissions)] => {
        assert_eq!(emissions.active_sensors, Some(false));
        assert_eq!(emissions.transmitting, Some(false));
        assert_eq!(emissions.handoff_sensors, Some(false));
      }
      other => panic!("expected one emissions order, got {other:?}"),
    }
  }

  #[tokio::test]
  async fn repair_takes_the_worst_listed_system_and_nothing_if_whole() {
    let mut world = two_ships(5_000.0 * KM).await;
    let intent = Intent {
      engineering: vec![EngineerVerb::Repair {
        priority: vec![ShipSystem::Maneuver, ShipSystem::Powerplant, ShipSystem::Weapon],
      }],
      ..Intent::default()
    };
    assert!(orders(&world, "Hunter", &intent).unwrap().is_empty(), "nothing to repair");

    {
      let own = world.ships.get_mut("Hunter").unwrap();
      own.crit_level[ShipSystem::Maneuver as usize] = 1;
      own.crit_level[ShipSystem::Weapon as usize] = 2;
      // Worse, but not on the list.
      own.crit_level[ShipSystem::Cargo as usize] = 3;
    }
    assert_eq!(
      fire_actions(&orders(&world, "Hunter", &intent).unwrap()),
      vec![ShipAction::Repair {
        system: ShipSystem::Weapon,
        engineer: 0
      }]
    );
  }

  /// A system no repair can fix is passed over even when it is the worst
  /// and on the list: a crew critical does not keep the drive waiting.
  #[tokio::test]
  async fn repair_passes_over_what_cannot_be_repaired() {
    let mut world = two_ships(5_000.0 * KM).await;
    let intent = Intent {
      engineering: vec![EngineerVerb::Repair {
        priority: vec![ShipSystem::Crew, ShipSystem::Fuel, ShipSystem::Maneuver],
      }],
      computer_repair: vec![ShipSystem::Crew],
      ..Intent::default()
    };
    {
      let own = world.ships.get_mut("Hunter").unwrap();
      own.crit_level[ShipSystem::Crew as usize] = 2;
      own.crit_level[ShipSystem::Fuel as usize] = 2;
      own.crit_level[ShipSystem::Maneuver as usize] = 1;
    }
    assert_eq!(
      fire_actions(&orders(&world, "Hunter", &intent).unwrap()),
      vec![ShipAction::Repair {
        system: ShipSystem::Maneuver,
        engineer: 0
      }]
    );
  }

  #[tokio::test]
  async fn orders_beyond_the_crew_aboard_are_dropped() {
    let world = two_ships(5_000.0 * KM).await;
    let operators = hunter(&world).get_crew().sensor_operators().max(1);
    let intent = Intent {
      sensors: vec![
        SensorVerb::Lock {
          target: "Quarry".to_string()
        };
        operators + 2
      ],
      ..Intent::default()
    };
    assert_eq!(fire_actions(&orders(&world, "Hunter", &intent).unwrap()).len(), operators);
  }

  #[tokio::test]
  async fn an_intercept_burns_toward_the_target_within_the_drive() {
    let world = two_ships(30_000.0 * KM).await;
    let intent = Intent {
      helm: Helm::Intercept {
        target: "Quarry".to_string(),
        band: Range::Medium,
      },
      ..Intent::default()
    };
    let plan = plan_of(&orders(&world, "Hunter", &intent).unwrap());
    let burn = plan.first().0;
    let drive = G * f64::from(hunter(&world).max_acceleration());
    assert!(burn.magnitude() <= drive * 1.001, "{burn:?} exceeds {drive}");
    assert!(burn.x > 0.0, "the first burn closes on a target out along +x: {burn:?}");
  }

  /// Holding Very Long against a ship coming on fast: a rendezvous would be
  /// a round behind her, so the helm burns straight away until the range
  /// opens.
  #[tokio::test]
  async fn holding_a_band_against_a_ship_closing_burns_away() {
    let mut world = two_ships(27_000.0 * KM).await;
    // The quarry is coming straight at us at 20 km/s: 7,200 km a round.
    world
      .ships
      .get_mut("Quarry")
      .unwrap()
      .set_velocity(Vec3::new(-20_000.0, 0.0, 0.0));
    let intent = Intent {
      helm: Helm::HoldRange {
        target: "Quarry".to_string(),
        band: Range::VeryLong,
      },
      ..Intent::default()
    };
    let plan = plan_of(&orders(&world, "Hunter", &intent).unwrap());
    let drive = G * f64::from(hunter(&world).max_acceleration());
    assert!(
      (plan.first().0 - Vec3::new(-drive, 0.0, 0.0)).magnitude() < 1e-6,
      "{:?}",
      plan.first().0
    );
  }

  /// Opening the range uses the whole drive: the dodge reserve and the gunner
  /// assist are let go first, then the plan burns at full thrust.
  #[tokio::test]
  async fn running_releases_the_thrust_held_back() {
    let mut world = two_ships(5_000.0 * KM).await;
    world
      .ships
      .get_mut("Hunter")
      .unwrap()
      .set_pilot_actions(Some(1), Some(true))
      .unwrap();
    let held = hunter(&world).max_acceleration();
    let intent = Intent {
      helm: Helm::OpenRange {
        target: "Quarry".to_string(),
      },
      evade: Some(1),
      assist_gunners: Some(true),
      ..Intent::default()
    };
    match &orders(&world, "Hunter", &intent).unwrap()[..] {
      [RequestMsg::SetPilotActions(pilot), RequestMsg::SetPlan(plan)] => {
        assert_eq!((pilot.dodge_thrust, pilot.assist_gunners), (Some(0), Some(false)));
        let burn = plan.plan.first().0.magnitude() / G;
        assert!((burn - f64::from(held + 2)).abs() < 1e-6, "burns {burn} G, held back {held} G");
      }
      other => panic!("expected a release then a plan, got {other:?}"),
    }
  }

  /// A dodge that keeps the whole drive back is not lost to the gunner
  /// assist: the assist, which needs a G of its own, is dropped instead. The
  /// drive counted is the whole of it, with what the pilot holds back now.
  #[tokio::test]
  async fn a_dodge_with_the_whole_drive_drops_the_assist() {
    let mut world = two_ships(5_000.0 * KM).await;
    world
      .ships
      .get_mut("Hunter")
      .unwrap()
      .set_pilot_actions(Some(0), Some(true))
      .unwrap();
    let drive = hunter(&world).max_acceleration() + 1;
    let intent = Intent {
      evade: Some(drive),
      assist_gunners: Some(true),
      ..Intent::default()
    };
    let requests = orders(&world, "Hunter", &intent).unwrap();
    let pilot = requests
      .iter()
      .find_map(|request| match request {
        RequestMsg::SetPilotActions(pilot) => Some(pilot),
        _ => None,
      })
      .expect("a pilot order");
    assert_eq!((pilot.dodge_thrust, pilot.assist_gunners), (Some(drive), Some(false)));
    // And the game takes it.
    let hunter = world.ships.get_mut("Hunter").unwrap();
    hunter.set_pilot_actions(pilot.dodge_thrust, pilot.assist_gunners).unwrap();
    assert_eq!(hunter.get_dodge_thrust(), drive);
  }

  /// A ship told to keep her dodge keeps it when she runs: the reserve is
  /// set, not released, and the burn stays within her cap.
  #[tokio::test]
  async fn running_keeps_a_dodge_it_was_told_to_keep() {
    let world = two_ships(5_000.0 * KM).await;
    let drive = hunter(&world).max_acceleration();
    let intent = Intent {
      helm: Helm::OpenRange {
        target: "Quarry".to_string(),
      },
      max_thrust: Some(0.0),
      evade: Some(drive),
      keep_dodge: true,
      ..Intent::default()
    };
    let requests = orders(&world, "Hunter", &intent).unwrap();
    let pilots: Vec<_> = requests
      .iter()
      .filter_map(|request| match request {
        RequestMsg::SetPilotActions(pilot) => Some(pilot.dodge_thrust),
        _ => None,
      })
      .collect();
    assert_eq!(pilots, vec![Some(drive)], "one pilot order, keeping the dodge");
    let burn = plan_of(&requests).first().0.magnitude();
    assert!(burn < 1e-9, "no thrust left to burn, burns {burn}");
  }

  /// Fire Control takes the fixed mounts from a pilot who will be flying this
  /// round, and leaves them to one who will only fire, whatever the pilot did
  /// last round.
  #[tokio::test]
  async fn fire_control_is_spent_on_this_rounds_flying() {
    let mut world = two_ships(500.0 * KM).await;
    {
      let mut design = (*hunter(&world).design).clone();
      design.weapons = vec![Weapon::single(WeaponType::Beam, WeaponMount::FixedMount)];
      let (still, crew) = (Vec3::zero(), Some(crate::crew::Crew::new()));
      world.add_ship("Hunter".to_string(), still, still, &std::sync::Arc::new(design), crew, None);
      let ship = world.ships.get_mut("Hunter").unwrap();
      ship.contacts = vec!["Quarry".to_string()];
      ship.plan = FlightPlan::default();
      ship.software_running = vec![crate::software::Software::new(SoftwareKind::FireControl, 1)];
    }
    let computer_fires = |world: &Entities, evade: u8| {
      let intent = Intent {
        evade: Some(evade),
        keep_dodge: true,
        fire: vec![Engage {
          target: "Quarry".to_string(),
          ..Engage::default()
        }],
        ..Intent::default()
      };
      let requests = orders(world, "Hunter", &intent).unwrap();
      let fired: Vec<bool> = fire_actions(&requests)
        .iter()
        .filter_map(|action| match action {
          ShipAction::FireAction { computer_fired, .. } => Some(*computer_fired),
          _ => None,
        })
        .collect();
      assert_eq!(fired.len(), 1, "{requests:?}");
      fired[0]
    };
    assert!(computer_fires(&world, 1), "coasting before, dodging now");
    let ship = world.ships.get_mut("Hunter").unwrap();
    ship.set_pilot_actions(Some(1), None).unwrap();
    assert!(!computer_fires(&world, 0), "dodging before, only firing now");
  }

  /// A ship under way with nothing in reach of her guns puts the whole drive
  /// into the burn: the dodge she was asked for is released, not set.
  #[tokio::test]
  async fn nothing_in_reach_puts_the_whole_drive_into_the_burn() {
    // Pulse lasers reach Long; 30,000 km is Very Long.
    let mut world = two_ships(30_000.0 * KM).await;
    world
      .ships
      .get_mut("Hunter")
      .unwrap()
      .set_pilot_actions(Some(1), Some(true))
      .unwrap();
    let drive = hunter(&world).max_acceleration() + 2;
    let intent = Intent {
      helm: Helm::Intercept {
        target: "Quarry".to_string(),
        band: Range::Short,
      },
      evade: Some(2),
      assist_gunners: Some(true),
      ..Intent::default()
    };
    match &orders(&world, "Hunter", &intent).unwrap()[..] {
      [RequestMsg::SetPilotActions(pilot), RequestMsg::SetPlan(plan), ..] => {
        assert_eq!((pilot.dodge_thrust, pilot.assist_gunners), (Some(0), Some(false)));
        let burn = plan.plan.first().0.magnitude() / G;
        assert!((burn - f64::from(drive)).abs() < 1e-6, "burns {burn} G of {drive}");
      }
      other => panic!("expected a release then a plan, got {other:?}"),
    }
  }

  /// With an enemy in reach, the reserve is set first and the burn is sized
  /// to what it leaves, so the game flies the plan instead of cutting it at
  /// the round's end. The game takes the pair in that order.
  #[tokio::test]
  async fn a_burn_is_sized_by_the_reserve_set_with_it() {
    let mut world = two_ships(5_000.0 * KM).await;
    let drive = hunter(&world).max_acceleration();
    assert!(drive >= 3, "the fixture's drive is {drive} G");
    let intent = Intent {
      helm: Helm::Intercept {
        target: "Quarry".to_string(),
        band: Range::Short,
      },
      evade: Some(drive - 2),
      assist_gunners: Some(true),
      ..Intent::default()
    };
    let requests = orders(&world, "Hunter", &intent).unwrap();
    let [RequestMsg::SetPilotActions(pilot), RequestMsg::SetPlan(plan), ..] = &requests[..] else {
      panic!("expected the reserve then a plan, got {requests:?}");
    };
    assert_eq!((pilot.dodge_thrust, pilot.assist_gunners), (Some(drive - 2), Some(true)));
    let burn = plan.plan.first().0.magnitude() / G;
    assert!((burn - 1.0).abs() < 1e-6, "one G left for the burn, burns {burn}");
    let hunter = world.ships.get_mut("Hunter").unwrap();
    hunter.set_pilot_actions(pilot.dodge_thrust, pilot.assist_gunners).unwrap();
    hunter.set_flight_plan(&plan.plan).unwrap();
    assert_eq!(hunter.max_acceleration(), 1);
  }

  /// A ship holding her course keeps her dodge whatever is in reach: there
  /// is no burn for the thrust to go to.
  #[tokio::test]
  async fn holding_keeps_the_dodge_with_nothing_in_reach() {
    let world = two_ships(30_000.0 * KM).await;
    let intent = Intent {
      helm: Helm::Hold,
      evade: Some(1),
      ..Intent::default()
    };
    let requests = orders(&world, "Hunter", &intent).unwrap();
    let pilots: Vec<_> = requests
      .iter()
      .filter_map(|request| match request {
        RequestMsg::SetPilotActions(pilot) => Some(pilot.dodge_thrust),
        _ => None,
      })
      .collect();
    assert_eq!(pilots, vec![Some(1)]);
  }

  /// An intercept on a ship burning hard away still brakes: the course is
  /// plotted against her velocity, not her burn, so it is a rendezvous (burn,
  /// then turn and brake) rather than a pursuit that never slows down.
  #[tokio::test]
  async fn an_intercept_on_a_burning_ship_still_brakes() {
    let mut world = two_ships(1_000_000.0 * KM).await;
    {
      let quarry = world.ships.get_mut("Quarry").unwrap();
      let away = Vec3::new(G * 3.0, 0.0, 0.0);
      quarry.plan = FlightPlan::new((away, DEFAULT_ACCEL_DURATION).into(), None);
    }
    let intent = Intent {
      helm: Helm::Intercept {
        target: "Quarry".to_string(),
        band: Range::Medium,
      },
      ..Intent::default()
    };
    let plan = plan_of(&orders(&world, "Hunter", &intent).unwrap());
    assert!(plan.second().is_some(), "a rendezvous has a braking leg: {plan:?}");
  }

  /// With contact, the course allows for her burn; without it, a blip's burn
  /// is not known and the course assumes she holds her velocity.
  #[tokio::test]
  async fn only_a_contacts_burn_is_used() {
    let mut world = two_ships(1_000_000.0 * KM).await;
    {
      let quarry = world.ships.get_mut("Quarry").unwrap();
      let sideways = Vec3::new(0.0, G, 0.0);
      quarry.plan = FlightPlan::new((sideways, DEFAULT_ACCEL_DURATION).into(), None);
    }
    let intent = Intent {
      helm: Helm::Intercept {
        target: "Quarry".to_string(),
        band: Range::Medium,
      },
      ..Intent::default()
    };
    let in_contact = plan_of(&orders(&world, "Hunter", &intent).unwrap());
    world.ships.get_mut("Hunter").unwrap().contacts.clear();
    let blip = plan_of(&orders(&world, "Hunter", &intent).unwrap());
    assert_ne!(in_contact, blip, "the contact's burn changes the course");
  }

  /// Two ships of a squadron side by side: the follower flies the guide's
  /// course, so they stay together.
  #[tokio::test]
  async fn a_follower_in_station_flies_the_guides_course() {
    let world = two_ships(1_000_000.0 * KM).await;
    let design = get_ship_template("Buccaneer").unwrap();
    let mut world = world;
    world.add_ship(
      "Wing".to_string(),
      Vec3::new(0.0, 300.0 * KM, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    let guide_helm = Helm::Intercept {
      target: "Quarry".to_string(),
      band: Range::Medium,
    };
    let guide = plan_of(
      &orders(
        &world,
        "Hunter",
        &Intent {
          helm: guide_helm.clone(),
          max_thrust: Some(1.0),
          ..Intent::default()
        },
      )
      .unwrap(),
    );
    let wing = plan_of(
      &orders(
        &world,
        "Wing",
        &Intent {
          helm: Helm::Follow {
            guide: "Hunter".to_string(),
            guide_helm: Box::new(guide_helm),
            guide_cap: Some(1.0),
          },
          ..Intent::default()
        },
      )
      .unwrap(),
    );
    assert_eq!(wing, guide);
  }

  /// A follower far from her guide closes on the guide, not on the enemy.
  #[tokio::test]
  async fn a_follower_out_of_station_closes_on_her_guide() {
    let mut world = two_ships(1_000_000.0 * KM).await;
    let design = get_ship_template("Buccaneer").unwrap();
    world.add_ship(
      "Wing".to_string(),
      Vec3::new(-200_000.0 * KM, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    let wing = plan_of(
      &orders(
        &world,
        "Wing",
        &Intent {
          helm: Helm::Follow {
            guide: "Hunter".to_string(),
            guide_helm: Box::new(Helm::Hold),
            guide_cap: None,
          },
          ..Intent::default()
        },
      )
      .unwrap(),
    );
    // The guide sits still at the origin: this round the wing burns toward
    // her (+x), and then flies the guide's own course -- here, none -- until
    // the next round's order. Braking is decided round by round.
    assert!(wing.first().0.x > 0.0, "{wing:?}");
    assert_eq!(wing.first().1, DELTA_TIME_ROUND, "{wing:?}");
    assert!(wing.second().as_ref().is_some_and(|leg| leg.0.magnitude() < 1e-9), "{wing:?}");
  }

  /// Fly a plan for one round: each leg for as much of the round as it lasts,
  /// then coast.
  fn fly(ship: &mut Ship, plan: &FlightPlan) {
    let mut left = DELTA_TIME_F64;
    let mut position = ship.get_position();
    let mut velocity = ship.get_velocity();
    for leg in plan.iter() {
      #[allow(clippy::cast_precision_loss)]
      let t = (leg.1 as f64).min(left);
      position += velocity * t + leg.0 * (0.5 * t * t);
      velocity += leg.0 * t;
      left -= t;
    }
    position += velocity * left;
    ship.set_position(position);
    ship.set_velocity(velocity);
    ship.plan = plan.clone();
  }

  /// A follower 20,000 km out of station and drifting away, while her guide
  /// burns for a distant enemy a quarter G below her drive (and turns to
  /// brake partway): round by round she closes on the guide on that quarter
  /// G and then stays with her, rather than swinging through and out the
  /// other side.
  #[tokio::test]
  async fn a_follower_closes_up_and_stays_in_station() {
    follower_rejoins(
      Vec3::new(-12_000.0 * KM, 16_000.0 * KM, 0.0),
      Vec3::new(-1_000.0, 1_700.0, 0.0),
      0.25,
      30,
    )
    .await;
  }

  /// The opening of Fire over Jupiter as it went wrong: a follower left to
  /// coast for a round while her guide burned, 2,667 km behind and 17.6 km/s
  /// slower. With the whole G the guide gives up for that, she rejoins.
  #[tokio::test]
  async fn a_follower_left_behind_for_a_round_rejoins() {
    follower_rejoins(Vec3::new(-2_667.0 * KM, 0.0, 0.0), Vec3::new(-17_653.0, 0.0, 0.0), 1.0, 15).await;
  }

  async fn follower_rejoins(offset: Vec3, drift: Vec3, margin: f64, within: u32) {
    let mut world = two_ships(2_000_000.0 * KM).await;
    let design = get_ship_template("Buccaneer").unwrap();
    world.add_ship("Wing".to_string(), offset, drift, &design, None, None);
    let drive = hunter(&world).max_acceleration();
    let guide_helm = Helm::Intercept {
      target: "Quarry".to_string(),
      band: Range::Long,
    };
    let cap = Some(f64::from(drive) - margin);
    let (_, short) = band_edges(Range::Short);
    let mut in_station_from = None;
    for round in 0..40 {
      let guide = plan_of(
        &orders(
          &world,
          "Hunter",
          &Intent {
            helm: guide_helm.clone(),
            max_thrust: cap,
            ..Intent::default()
          },
        )
        .unwrap(),
      );
      let wing = plan_of(
        &orders(
          &world,
          "Wing",
          &Intent {
            helm: Helm::Follow {
              guide: "Hunter".to_string(),
              guide_helm: Box::new(guide_helm.clone()),
              guide_cap: cap,
            },
            ..Intent::default()
          },
        )
        .unwrap(),
      );
      fly(world.ships.get_mut("Hunter").unwrap(), &guide);
      fly(world.ships.get_mut("Wing").unwrap(), &wing);
      let (hunter_ship, wing_ship) = (hunter(&world), world.ships["Wing"].clone());
      let apart = (hunter_ship.get_position() - wing_ship.get_position()).magnitude();
      let drift = (hunter_ship.get_velocity() - wing_ship.get_velocity()).magnitude() * DELTA_TIME_F64;
      let in_station = apart <= short && drift <= short;
      match (in_station_from, in_station) {
        (None, true) => in_station_from = Some(round),
        (Some(from), false) => panic!(
          "in station from round {from}, out again at round {round}: {:.0} km apart, drifting {:.0} km a round",
          apart / KM,
          drift / KM
        ),
        _ => {}
      }
    }
    assert!(
      in_station_from.is_some_and(|round| round < within),
      "never closed up: in station from {in_station_from:?}"
    );
  }

  #[tokio::test]
  async fn a_thrust_cap_holds_the_burn_down() {
    let world = two_ships(5_000.0 * KM).await;
    let intent = Intent {
      helm: Helm::OpenRange {
        target: "Quarry".to_string(),
      },
      max_thrust: Some(1.0),
      ..Intent::default()
    };
    let plan = plan_of(&orders(&world, "Hunter", &intent).unwrap());
    assert!((plan.first().0.magnitude() - G).abs() < 1e-6, "{:?}", plan.first().0);
  }

  #[tokio::test]
  async fn opening_the_range_burns_straight_away_at_full_thrust() {
    let world = two_ships(5_000.0 * KM).await;
    let intent = Intent {
      helm: Helm::OpenRange {
        target: "Quarry".to_string(),
      },
      ..Intent::default()
    };
    let plan = plan_of(&orders(&world, "Hunter", &intent).unwrap());
    let drive = G * f64::from(hunter(&world).max_acceleration());
    assert!((plan.first().0 - Vec3::new(-drive, 0.0, 0.0)).magnitude() < 1e-6);
  }

  /// Going quiet hides a ship; firing gives it away; only a stealthy hull can
  /// slip a contact by opening the range.
  #[tokio::test]
  async fn silence_hides_and_firing_reveals() {
    config_test_ship_templates().await;
    let watcher = ship_of("Buccaneer", 0.0);
    let executor = ship_of("HMS Executor", 20_000.0 * KM);
    let odds = detection(&watcher, &executor);
    let find = |posture, firing| {
      odds
        .iter()
        .find(|o| o.posture == posture && o.firing == firing)
        .unwrap()
        .clone()
    };
    assert!(
      find(Posture::Silent, false).found < find(Posture::Active, false).found,
      "{odds:?}"
    );
    assert!(
      find(Posture::Silent, false).found < find(Posture::Silent, true).found,
      "{odds:?}"
    );

    assert!(
      find(Posture::Silent, false).slip_by_opening > 0.0,
      "the Executor's stealth can shake a contact"
    );

    let plain = ship_of("Buccaneer", 20_000.0 * KM);
    assert!(detection(&watcher, &plain).iter().all(|o| o.slip_by_opening == 0.0));
    let far = ship_of("Buccaneer", 1.0e12);
    assert!(
      detection(&watcher, &far).iter().all(|o| o.found == 0.0),
      "nothing is found at Distant"
    );
  }

  #[test]
  fn dice_add_up() {
    assert!((chance_of_success(0) - 15.0 / 36.0).abs() < 1e-12);
    assert!((chance_of_success(6) - 1.0).abs() < 1e-12);
    assert!(chance_of_success(-5).abs() < 1e-12);
    let two = dice_distribution(2);
    assert!((two.iter().sum::<f64>() - 1.0).abs() < 1e-12);
    assert!((two[7] - 6.0 / 36.0).abs() < 1e-12);
    assert_eq!(dice_distribution(0), vec![1.0]);
  }

  fn ship_of(design: &str, x: f64) -> Ship {
    let design = get_ship_template(design).unwrap();
    Ship::new("x".to_string(), Vec3::new(x, 0.0, 0.0), Vec3::zero(), &design, None, None)
  }

  fn at(table: &[BandOdds], band: Range) -> &BandOdds {
    table.iter().find(|odds| odds.band == band).unwrap()
  }

  /// The Executor's particle barbette reaches Very Long; a Buccaneer's pulse
  /// lasers stop at Long. At Very Long the Executor hits and cannot be hit
  /// back -- the case for staying out there.
  #[tokio::test]
  async fn a_longer_reach_shows_as_a_band_only_one_side_can_shoot_in() {
    config_test_ship_templates().await;
    let executor = ship_of("HMS Executor", 0.0);
    let buccaneer = ship_of("Buccaneer", 30_000.0 * KM);
    let skill = |_: usize| 2;
    let ours = engagement(&executor, &buccaneer, &skill, buccaneer.design.armor);
    let theirs = engagement(&buccaneer, &executor, &skill, executor.design.armor);

    assert!(at(&ours, Range::VeryLong).expected_damage > 0.0, "{ours:?}");
    assert!(at(&ours, Range::VeryLong).best_chance > 0.0);
    assert_eq!(at(&theirs, Range::VeryLong).mounts, 0, "{theirs:?}");
    assert!(at(&theirs, Range::Long).expected_damage > 0.0);
    // A worse range is a worse shot.
    assert!(at(&ours, Range::VeryLong).best_chance < at(&ours, Range::Short).best_chance);
  }

  /// Armour clips low damage rolls to nothing, so a light gun against a heavy
  /// hull loses most of its effect.
  #[tokio::test]
  async fn heavy_armour_shrinks_what_a_light_gun_can_do() {
    config_test_ship_templates().await;
    let buccaneer = ship_of("Buccaneer", 0.0);
    let target = ship_of("Gazulin Trader", 5_000.0 * KM);
    let skill = |_: usize| 1;
    let bare = at(&engagement(&buccaneer, &target, &skill, 0), Range::Medium).expected_damage;
    let armoured = at(&engagement(&buccaneer, &target, &skill, 8), Range::Medium).expected_damage;
    // Twin pulse turrets: about 9 expected against armour 8, 29 against none.
    // The turret's bonus dice come after armour, which is why it is not less.
    assert!(armoured > 0.0 && armoured < bare / 2.0, "{armoured} against {bare}");
  }

  /// A battery is one entry worth all its mounts: the odds it carries are
  /// the single mount's times the count, so sharing out fire assigns it
  /// whole, with its whole weight. A missile battery's launch is every rack.
  #[tokio::test]
  async fn a_battery_prices_as_its_mounts() {
    config_test_ship_templates().await;
    let target = ship_of("Buccaneer", 5_000.0 * KM);
    let barbette = Weapon::single(WeaponType::Particle, WeaponMount::Barbette);
    let mut single = ship_of("Gazulin Trader", 0.0);
    single.set_weapons(Some(vec![barbette.clone()]));
    single.fixup_current_values();
    let mut battery = single.clone();
    battery.set_weapons(Some(vec![barbette.times(4)]));
    battery.fixup_current_values();
    let skill = |_: usize| 2;
    let one = at(&engagement(&single, &target, &skill, 0), Range::Medium).by_mount[0].1;
    let table = engagement(&battery, &target, &skill, 0);
    let four = at(&table, Range::Medium);
    assert_eq!(four.mounts, 1, "one entry");
    assert!(
      (four.by_mount[0].1 - 4.0 * one).abs() < 1e-9,
      "{} against {one}",
      four.by_mount[0].1
    );

    let racks = Weapon::uniform(WeaponType::Missile, WeaponMount::Turret, 3).times(4);
    assert_eq!(launch_size(&racks, WeaponType::Missile), Some((12, 1)));
  }

  /// A spinal-armed design for these tests: a 30,000-ton monitor with a 2×
  /// meson and one triple beam turret.
  fn monitor() -> Arc<crate::ship::ShipDesignTemplate> {
    Arc::new(crate::ship::ShipDesignTemplate {
      name: "Monitor".to_string(),
      displacement: 30_000,
      hull: 15_000,
      maneuver: 1,
      power: 10_000,
      tl: 15,
      weapons: vec![
        Weapon::single(WeaponType::Meson, WeaponMount::Spinal { multiple: 2, tl: None }),
        Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 3),
      ],
      ..crate::ship::ShipDesignTemplate::default()
    })
  }

  /// A spinal is priced like any gun, at ×1,000 and with its size DMs: a
  /// cruiser takes thousands from it, and a fighter that is manoeuvring
  /// takes nothing, since it cannot be attacked at all.
  #[tokio::test]
  async fn a_spinal_prices_at_a_thousand_and_not_against_a_fighter() {
    config_test_ship_templates().await;
    let design = monitor();
    let attacker = Ship::new("Monitor".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    let mut cruiser = Ship::new(
      "Cruiser".to_string(),
      Vec3::new(5_000.0 * KM, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    let skill = |_: usize| 2;
    let medium = at(&engagement(&attacker, &cruiser, &skill, 10), Range::Medium).clone();
    let spinal = medium.by_mount.iter().find(|(mount, _)| *mount == 0).unwrap().1;
    assert!(spinal > 10_000.0, "12D ×1,000, through any armour: {spinal}");
    // Past its Long reach it does not bear.
    assert_eq!(
      at(&engagement(&attacker, &cruiser, &skill, 10), Range::VeryLong).by_mount,
      vec![]
    );

    let fighter = |still: bool| {
      let mut fighter = ship_of("Light Fighter", 5_000.0 * KM);
      fighter.held_still = still;
      at(&engagement(&attacker, &fighter, &skill, 0), Range::Medium).clone()
    };
    let moving = fighter(false);
    assert!(moving.by_mount.iter().all(|(mount, _)| *mount != 0), "{moving:?}");
    assert_eq!(moving.mounts, 1, "only the turret can attack");
    // Held still, she can be attacked, at DM-8: with gunner 2 at Medium it
    // needs a 14 on two dice, so it is priced, at nothing.
    let still = fighter(true);
    assert!(still.by_mount.iter().any(|(mount, _)| *mount == 0), "{still:?}");
    assert_eq!(still.mounts, 2);

    // A ship of 5,000 tons or less is DM-8, so it expects less than the
    // cruiser.
    cruiser.design = Arc::new(crate::ship::ShipDesignTemplate {
      displacement: 5_000,
      ..(*design).clone()
    });
    let small = at(&engagement(&attacker, &cruiser, &skill, 10), Range::Medium).clone();
    let small_spinal = small.by_mount.iter().find(|(mount, _)| *mount == 0).unwrap().1;
    assert!(small_spinal < spinal / 4.0, "{small_spinal} against {spinal}");
  }

  /// Fire orders leave a spinal off a target it cannot attack, so it is free
  /// for the next one.
  #[tokio::test]
  async fn a_spinal_is_not_wasted_on_a_fighter() {
    config_test_ship_templates().await;
    let design = monitor();
    let mut world = Entities::new();
    world.add_ship("Monitor".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    let fighter = get_ship_template("Light Fighter").unwrap();
    world.add_ship(
      "Fighter".to_string(),
      Vec3::new(5_000.0 * KM, 0.0, 0.0),
      Vec3::zero(),
      &fighter,
      None,
      None,
    );
    world.add_ship(
      "Cruiser".to_string(),
      Vec3::new(6_000.0 * KM, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    world.ships.get_mut("Monitor").unwrap().contacts = vec!["Fighter".to_string(), "Cruiser".to_string()];
    let intent = Intent {
      fire: vec![
        Engage {
          target: "Fighter".to_string(),
          ..Engage::default()
        },
        Engage {
          target: "Cruiser".to_string(),
          ..Engage::default()
        },
      ],
      ..Intent::default()
    };
    let fired: Vec<(usize, String)> = fire_actions(&orders(&world, "Monitor", &intent).unwrap())
      .into_iter()
      .filter_map(|action| match action {
        ShipAction::FireAction { weapon_id, target, .. } => Some((weapon_id, target)),
        _ => None,
      })
      .collect();
    assert!(fired.contains(&(1, "Fighter".to_string())), "{fired:?}");
    assert!(fired.contains(&(0, "Cruiser".to_string())), "{fired:?}");
  }

  #[tokio::test]
  async fn a_helm_order_naming_a_missing_ship_is_an_error() {
    let world = two_ships(5_000.0 * KM).await;
    let intent = Intent {
      helm: Helm::Intercept {
        target: "Ghost".to_string(),
        band: Range::Short,
      },
      ..Intent::default()
    };
    assert!(orders(&world, "Hunter", &intent).is_err());
  }

  /// The two Buccaneers at rest `distance` metres apart, with a world the
  /// size of the Moon at `at`, and Hunter moving at `velocity`.
  async fn beside_a_world(distance: f64, at: Vec3, velocity: Vec3) -> Entities {
    let mut world = two_ships(distance).await;
    world
      .add_planet("World".to_string(), at, "grey".to_string(), None, 1.7e6, 7.35e22, vec![])
      .unwrap();
    world.check_references().unwrap();
    world.ships.get_mut("Quarry").unwrap().set_velocity(Vec3::zero());
    world.ships.get_mut("Hunter").unwrap().set_velocity(velocity);
    world
  }

  /// Give Hunter the plan her intent asks for and play the round out. `false`
  /// once she is lost.
  fn fly_a_round(world: &mut Entities, intent: &Intent, rng: &mut rand::rngs::SmallRng) -> bool {
    let requests = orders(world, "Hunter", intent).unwrap();
    for request in &requests {
      if let RequestMsg::SetPlan(plan) = request {
        world.ships.get_mut("Hunter").unwrap().set_flight_plan(&plan.plan).unwrap();
      }
    }
    let snapshot = world.ship_deep_copy();
    world.update_all(&snapshot, &crate::action::BoostMap::default(), rng);
    world.ships.contains_key("Hunter")
  }

  /// A world square in the way of an intercept is gone round: she neither
  /// flies into it nor sits behind it, and comes up on her quarry.
  #[tokio::test]
  async fn an_intercept_goes_round_a_world_in_the_way() {
    use rand::SeedableRng;
    let apart = 40_000.0 * KM;
    let mut world = beside_a_world(apart, Vec3::new(apart / 2.0, 0.0, 0.0), Vec3::zero()).await;
    let intent = Intent {
      helm: Helm::Intercept {
        target: "Quarry".to_string(),
        band: Range::Short,
      },
      ..Intent::default()
    };
    // Plotted as if space were empty, the course runs her into the world.
    let own = hunter(&world);
    let quarry = world.ships["Quarry"].clone();
    let straight = rendezvous(&[], &own, &quarry, aim_point(Range::Short), 3.0 * G);
    let bodies = world.bodies_now();
    assert_eq!(
      gravity::plan_impact(&bodies, own.get_position(), own.get_velocity(), &straight, 3.0 * G, 20),
      Some("World".to_string())
    );

    let mut rng = rand::rngs::SmallRng::seed_from_u64(1);
    let range = |world: &Entities| (hunter(world).get_position() - Vec3::new(apart, 0.0, 0.0)).magnitude();
    let mut rounds = 0;
    while range(&world) > 2_000.0 * KM {
      rounds += 1;
      assert!(fly_a_round(&mut world, &intent, &mut rng), "she was lost in round {rounds}");
      assert!(rounds < 40, "still {:.0} km off after {rounds} rounds", range(&world) / KM);
    }
  }

  /// A ship whose plan would take her into a world is flown clear of it,
  /// whatever her orders: holding her course, or running from an enemy
  /// straight at the ground.
  #[tokio::test]
  async fn a_ship_bound_for_the_ground_is_flown_clear_of_it() {
    use rand::SeedableRng;
    let up = 1.7e6 + 5_000.0 * KM;
    for helm in [
      Helm::Hold,
      Helm::OpenRange {
        target: "Quarry".to_string(),
      },
    ] {
      // The world is ahead of her and her quarry behind, and she is closing
      // on the world at 3 km/s: under half an hour from the ground.
      let mut world = beside_a_world(-30_000.0 * KM, Vec3::new(up, 0.0, 0.0), Vec3::new(3_000.0, 0.0, 0.0)).await;
      let intent = Intent {
        helm: helm.clone(),
        ..Intent::default()
      };
      let own = hunter(&world);
      let bodies = world.bodies_now();
      let ahead =
        |plan: &FlightPlan| gravity::plan_impact(&bodies, own.get_position(), own.get_velocity(), plan, 3.0 * G, 10);
      assert_eq!(ahead(&own.plan), Some("World".to_string()), "{helm:?}");
      let plan = plan_of(&orders(&world, "Hunter", &intent).unwrap());
      assert_eq!(ahead(&plan), None, "{helm:?}: {plan:?}");

      let mut rng = rand::rngs::SmallRng::seed_from_u64(1);
      for round in 0..12 {
        assert!(
          fly_a_round(&mut world, &intent, &mut rng),
          "{helm:?}: she was lost in round {round}"
        );
      }
    }
  }
}

#[cfg(test)]
mod flight_tests {
  use super::*;
  use crate::ship::{
    config_test_ship_templates, get_ship_template, FeatureKind, ShipDesignTemplate, ShipFeature, Team,
  };
  use crate::software::Software;
  use cgmath::Zero;
  use std::sync::Arc;

  const KM: f64 = 1000.0;

  /// A 50,000-ton carrier with thirty 50-ton docking spaces, one launch
  /// tube and one recovery deck, and a hundred missiles in stores.
  fn carrier_design() -> Arc<ShipDesignTemplate> {
    let feature = |name: &str, power: u32, kind: FeatureKind| ShipFeature {
      name: name.to_string(),
      power,
      default_on: true,
      kind: Some(kind),
    };
    Arc::new(ShipDesignTemplate {
      name: "Test Carrier".to_string(),
      displacement: 50_000,
      hull: 27_500,
      armor: 10,
      maneuver: 4,
      jump: 2,
      power: 60_000,
      fuel: 10_000,
      crew: 500,
      computer: 20,
      features: vec![
        feature(
          "Docking spaces",
          0,
          FeatureKind::DockingSpace {
            craft_tons: 50,
            count: 30,
          },
        ),
        feature(
          "Launch tube",
          500,
          FeatureKind::LaunchTube {
            craft_tons: 50,
            count: 1,
          },
        ),
        feature(
          "Recovery deck",
          500,
          FeatureKind::RecoveryDeck {
            craft_tons: 50,
            count: 1,
          },
        ),
      ],
      magazine: Magazine {
        missiles: 100,
        ..Default::default()
      },
      software: vec![Software::new(SoftwareKind::JumpControl, 2)],
      ..Default::default()
    })
  }

  /// The carrier at the origin on Blue with `craft` heavy fighters aboard,
  /// "Fighter 1" up, the first half in "Wing B" and the rest in "Wing A";
  /// and a Red Buccaneer, "Raider", `distance` metres off along x, in her
  /// contacts when `seen`.
  async fn scene(craft: usize, distance: f64, seen: bool) -> Entities {
    config_test_ship_templates().await;
    let mut world = Entities::new();
    world.add_ship("Carrier".to_string(), Vec3::zero(), Vec3::zero(), &carrier_design(), None, None);
    let fighter = get_ship_template("Heavy Fighter").unwrap();
    {
      let carrier = world.ships.get_mut("Carrier").unwrap();
      carrier.team = Some(Team::Blue);
      for n in 1..=craft {
        let mut ship = Ship::new(format!("Fighter {n:02}"), Vec3::zero(), Vec3::zero(), &fighter, None, None);
        ship.team = Some(Team::Blue);
        ship.squadron = Some(if n <= craft / 2 { "Wing B" } else { "Wing A" }.to_string());
        carrier.embark(ship);
      }
      if seen {
        carrier.contacts = vec!["Raider".to_string()];
      }
    }
    let raider = get_ship_template("Buccaneer").unwrap();
    world.add_ship(
      "Raider".to_string(),
      Vec3::new(distance, 0.0, 0.0),
      Vec3::zero(),
      &raider,
      None,
      None,
    );
    world.ships.get_mut("Raider").unwrap().team = Some(Team::Red);
    world
  }

  /// A heavy fighter of the carrier's on the plot, `distance` metres from
  /// her along y, with the carrier's contacts.
  fn put_out(world: &mut Entities, name: &str, distance: f64) {
    let fighter = get_ship_template("Heavy Fighter").unwrap();
    world.add_ship(
      name.to_string(),
      Vec3::new(0.0, distance, 0.0),
      Vec3::zero(),
      &fighter,
      None,
      None,
    );
    let contacts = world.ships["Carrier"].contacts.clone();
    let craft = world.ships.get_mut(name).unwrap();
    craft.team = Some(Team::Blue);
    craft.carrier = Some("Carrier".to_string());
    craft.contacts = contacts;
  }

  fn spend(craft: &mut Ship) {
    for load in &mut craft.loaded {
      *load = Magazine::default();
    }
    craft.magazine = Magazine::default();
  }

  fn actions_of(requests: &[RequestMsg]) -> Vec<ShipAction> {
    requests
      .iter()
      .filter_map(|request| match request {
        RequestMsg::ModifyActions(list) => Some(list[0].1.clone()),
        _ => None,
      })
      .flatten()
      .collect()
  }

  fn launched(requests: &[RequestMsg]) -> Option<Vec<String>> {
    actions_of(requests).into_iter().find_map(|action| match action {
      ShipAction::Launch { craft } => Some(craft),
      _ => None,
    })
  }

  fn has_plan(requests: &[RequestMsg]) -> bool {
    requests.iter().any(|request| matches!(request, RequestMsg::SetPlan(_)))
  }

  fn plan_of(requests: &[RequestMsg]) -> FlightPlan {
    requests
      .iter()
      .find_map(|request| match request {
        RequestMsg::SetPlan(plan) => Some(plan.plan.clone()),
        _ => None,
      })
      .unwrap_or_else(|| panic!("expected a plan, got {requests:?}"))
  }

  fn lands(requests: &[RequestMsg]) -> bool {
    actions_of(requests)
      .iter()
      .any(|action| matches!(action, ShipAction::Land { .. }))
  }

  /// With an enemy in contact within Very Long the carrier launches as many
  /// as her tube takes; at Distant, or unseen, she keeps them aboard.
  #[tokio::test]
  async fn a_carrier_launches_when_an_enemy_is_within_very_long() {
    let intent = Intent::default();
    let world = scene(12, 40_000.0 * KM, true).await;
    let requests = orders(&world, "Carrier", &intent).unwrap();
    let out = launched(&requests).expect("a launch order");
    assert_eq!(out.len(), 10, "{out:?}");

    let world = scene(12, 60_000.0 * KM, true).await;
    assert_eq!(launched(&orders(&world, "Carrier", &intent).unwrap()), None, "at Distant");
    let world = scene(12, 40_000.0 * KM, false).await;
    assert_eq!(launched(&orders(&world, "Carrier", &intent).unwrap()), None, "not in contact");
  }

  /// A round's launches come from one wing before the next, and a craft
  /// waiting on the stores to rearm, or with nothing to fight with, stays
  /// aboard.
  #[tokio::test]
  async fn launches_come_wing_by_wing_and_rearming_craft_wait() {
    let mut world = scene(12, 40_000.0 * KM, true).await;
    {
      let carrier = world.ships.get_mut("Carrier").unwrap();
      // Fighter 07 (Wing A) has fired everything and will rearm next round.
      let index = carrier.embarked.iter().position(|c| c.get_name() == "Fighter 07").unwrap();
      spend(&mut carrier.embarked[index]);
    }
    let out = launched(&orders(&world, "Carrier", &Intent::default()).unwrap()).unwrap();
    let wing_a: Vec<String> = (8..=12).map(|n| format!("Fighter {n:02}")).collect();
    assert_eq!(out[..5], wing_a[..], "Wing A first, without the rearming craft: {out:?}");
    let wing_b: Vec<String> = (1..=5).map(|n| format!("Fighter {n:02}")).collect();
    assert_eq!(out[5..], wing_b[..], "then Wing B: {out:?}");

    // With the stores empty as well there is nothing to rearm her with, so
    // she is ready as she is: she still has her laser.
    world.ships.get_mut("Carrier").unwrap().magazine = Magazine::default();
    let out = launched(&orders(&world, "Carrier", &Intent::default()).unwrap()).unwrap();
    assert!(out.contains(&"Fighter 07".to_string()), "{out:?}");
  }

  /// A craft whose missiles are all gone flies back to her carrier -- a
  /// plan toward her, whatever helm she was given -- and gives *Land* only
  /// once on the approach: within Short, matched, and with the carrier not
  /// burning; then she coasts, so neither ship's thrust counts against the
  /// check. With nothing in the carrier's stores to rearm her she stays
  /// out: she still has her laser.
  #[tokio::test]
  async fn a_spent_craft_goes_home_and_lands_when_close() {
    let mut world = scene(0, 8_000.0 * KM, true).await;
    put_out(&mut world, "Fighter 1", 20_000.0 * KM);
    spend(world.ships.get_mut("Fighter 1").unwrap());
    let intent = Intent {
      helm: Helm::Hold,
      ..Intent::default()
    };
    let requests = orders(&world, "Fighter 1", &intent).unwrap();
    assert!(has_plan(&requests), "she plots a course home: {requests:?}");
    assert!(!lands(&requests), "too far to land this round: {requests:?}");
    assert!(plan_of(&requests).first().0.magnitude() > G, "she burns for home: {requests:?}");

    // Within Short and matched: coast and land.
    world
      .ships
      .get_mut("Fighter 1")
      .unwrap()
      .set_position(Vec3::new(0.0, 800.0 * KM, 0.0));
    let requests = orders(&world, "Fighter 1", &intent).unwrap();
    assert!(lands(&requests), "{requests:?}");
    assert_eq!(plan_of(&requests).first().0, Vec3::zero(), "she coasts in: {requests:?}");
    let home = Some(Flight::Land {
      carrier: "Carrier".to_string(),
    });
    assert_eq!(flight(&world, &world.ships["Fighter 1"], &intent), home);

    // Passing too fast, or the carrier burning: close on her, no Land yet.
    world
      .ships
      .get_mut("Fighter 1")
      .unwrap()
      .set_velocity(Vec3::new(10_000.0, 0.0, 0.0));
    let requests = orders(&world, "Fighter 1", &intent).unwrap();
    assert!(!lands(&requests) && has_plan(&requests), "{requests:?}");
    world.ships.get_mut("Fighter 1").unwrap().set_velocity(Vec3::zero());
    world.ships.get_mut("Carrier").unwrap().plan = FlightPlan::new((Vec3::new(0.0, 3.0 * G, 0.0), 1000).into(), None);
    assert!(
      !lands(&orders(&world, "Fighter 1", &intent).unwrap()),
      "the carrier is burning 3 G"
    );
    world.ships.get_mut("Carrier").unwrap().plan = FlightPlan::default();

    world.ships.get_mut("Carrier").unwrap().magazine = Magazine::default();
    assert_eq!(flight(&world, &world.ships["Fighter 1"], &intent), None);
  }

  /// A craft with her loads full stays out while an enemy is in contact --
  /// withdrawing any *Land* she had standing from before -- and goes home
  /// once none is.
  #[tokio::test]
  async fn a_craft_with_nothing_to_fight_goes_home() {
    let mut world = scene(0, 8_000.0 * KM, true).await;
    put_out(&mut world, "Fighter 1", 800.0 * KM);
    let craft = world.ships["Fighter 1"].clone();
    assert_eq!(flight(&world, &craft, &Intent::default()), None);
    let requests = orders(&world, "Fighter 1", &Intent::default()).unwrap();
    assert!(actions_of(&requests).contains(&ShipAction::ClearLand), "{requests:?}");
    world.ships.get_mut("Fighter 1").unwrap().contacts.clear();
    let craft = world.ships["Fighter 1"].clone();
    assert_eq!(
      flight(&world, &craft, &Intent::default()),
      Some(Flight::Land {
        carrier: "Carrier".to_string()
      })
    );
    assert!(lands(&orders(&world, "Fighter 1", &Intent::default()).unwrap()));
  }

  /// A carrier about to jump launches nothing, and her craft come home
  /// while Jump Control runs.
  #[tokio::test]
  async fn craft_come_home_before_the_carrier_jumps() {
    let mut world = scene(12, 40_000.0 * KM, true).await;
    put_out(&mut world, "Fighter 20", 5_000.0 * KM);
    let jumping = Intent {
      engineering: vec![EngineerVerb::Jump],
      ..Intent::default()
    };
    assert_eq!(
      launched(&orders(&world, "Carrier", &jumping).unwrap()),
      None,
      "no launch on the way out"
    );
    let craft = world.ships["Fighter 20"].clone();
    assert_eq!(
      flight(&world, &craft, &Intent::default()),
      None,
      "the carrier has not started Jump Control yet"
    );

    world.ships.get_mut("Carrier").unwrap().software_running = vec![Software::new(SoftwareKind::JumpControl, 2)];
    assert_eq!(launched(&orders(&world, "Carrier", &Intent::default()).unwrap()), None);
    let craft = world.ships["Fighter 20"].clone();
    assert_eq!(
      flight(&world, &craft, &Intent::default()),
      Some(Flight::Land {
        carrier: "Carrier".to_string()
      })
    );
  }

  /// A commander's flight order stands in place of the crews': a craft told
  /// to hold stays out with her loads full and withdraws any *Land* she had,
  /// but goes home once spent; a carrier launches the craft she is told to,
  /// once each and no more than the tube takes, or none when told to hold.
  #[tokio::test]
  async fn a_commanders_flight_order_overrides_the_crews() {
    let mut world = scene(12, 40_000.0 * KM, true).await;
    put_out(&mut world, "Fighter 20", 800.0 * KM);
    world.ships.get_mut("Fighter 20").unwrap().contacts.clear();
    let hold = Intent {
      flight: Some(Flight::Hold),
      ..Intent::default()
    };
    let requests = orders(&world, "Fighter 20", &hold).unwrap();
    assert!(!lands(&requests) && !has_plan(&requests), "{requests:?}");
    assert!(actions_of(&requests).contains(&ShipAction::ClearLand), "{requests:?}");
    spend(world.ships.get_mut("Fighter 20").unwrap());
    assert!(
      lands(&orders(&world, "Fighter 20", &hold).unwrap()),
      "spent, she goes home even when told to hold"
    );

    let named = Intent {
      flight: Some(Flight::Launch {
        craft: ["Fighter 03", "Fighter 01", "Fighter 03", "Nobody"]
          .iter()
          .map(ToString::to_string)
          .collect(),
        count: None,
      }),
      ..Intent::default()
    };
    assert_eq!(
      launched(&orders(&world, "Carrier", &named).unwrap()),
      Some(vec!["Fighter 03".to_string(), "Fighter 01".to_string()])
    );
    let counted = Intent {
      flight: Some(Flight::Launch {
        craft: vec![],
        count: Some(3),
      }),
      ..Intent::default()
    };
    assert_eq!(
      launched(&orders(&world, "Carrier", &counted).unwrap()).map(|out| out.len()),
      Some(3)
    );
    let all = Intent {
      flight: Some(Flight::Launch {
        craft: vec![],
        count: Some(50),
      }),
      ..Intent::default()
    };
    assert_eq!(
      launched(&orders(&world, "Carrier", &all).unwrap()).map(|out| out.len()),
      Some(10),
      "the tube's rate caps it"
    );
    assert_eq!(launched(&orders(&world, "Carrier", &hold).unwrap()), None, "told to hold");
  }

  /// Two wings on the approach at once land one at a time: the check loses
  /// a point for every other craft coming in that is not of the squadron.
  #[tokio::test]
  async fn wings_land_one_at_a_time() {
    let mut world = scene(0, 8_000.0 * KM, true).await;
    for (name, wing) in [
      ("Fighter 1", "Wing B"),
      ("Fighter 2", "Wing A"),
      ("Fighter 3", "Wing B"),
    ] {
      put_out(&mut world, name, 600.0 * KM);
      let craft = world.ships.get_mut(name).unwrap();
      craft.squadron = Some(wing.to_string());
      craft.contacts.clear();
    }
    assert!(
      lands(&orders(&world, "Fighter 2", &Intent::default()).unwrap()),
      "Wing A's turn"
    );
    assert!(
      !lands(&orders(&world, "Fighter 1", &Intent::default()).unwrap()),
      "Wing B waits on station"
    );
    assert!(!lands(&orders(&world, "Fighter 3", &Intent::default()).unwrap()));
    // Wing A gone aboard: Wing B's turn.
    world.ships.remove("Fighter 2");
    assert!(lands(&orders(&world, "Fighter 1", &Intent::default()).unwrap()));
    assert!(lands(&orders(&world, "Fighter 3", &Intent::default()).unwrap()));
  }

  /// A ship held still by a berth operation gives no flight order of her
  /// own: she is in one.
  #[tokio::test]
  async fn a_pinned_ship_leaves_flight_operations_alone() {
    let mut world = scene(12, 40_000.0 * KM, true).await;
    put_out(&mut world, "Fighter 20", 5_000.0 * KM);
    spend(world.ships.get_mut("Fighter 20").unwrap());
    world.ships.get_mut("Fighter 20").unwrap().pinned = true;
    world.ships.get_mut("Carrier").unwrap().pinned = true;
    assert_eq!(flight(&world, &world.ships["Fighter 20"], &Intent::default()), None);
    assert_eq!(flight(&world, &world.ships["Carrier"], &Intent::default()), None);
  }

  /// Spent means the launchers have nothing left, in the mounts or the
  /// stores; a laser fighter is never spent, nor an unarmed ship. A heavy
  /// fighter spent still has her laser, so she is not useless.
  #[tokio::test]
  async fn spent_is_for_launchers_with_nothing_left() {
    config_test_ship_templates().await;
    let heavy = get_ship_template("Heavy Fighter").unwrap();
    let mut fighter = Ship::new("H".to_string(), Vec3::zero(), Vec3::zero(), &heavy, None, None);
    assert!(!loads_spent(&fighter));
    spend(&mut fighter);
    assert!(loads_spent(&fighter));
    assert!(!nothing_to_fight_with(&fighter), "a beam laser beside the rack");
    let light = get_ship_template("Light Fighter").unwrap();
    let laser = Ship::new("L".to_string(), Vec3::zero(), Vec3::zero(), &light, None, None);
    assert!(!loads_spent(&laser));
    let unarmed = Ship::new(
      "U".to_string(),
      Vec3::zero(),
      Vec3::zero(),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );
    assert!(!loads_spent(&unarmed));
  }
}
