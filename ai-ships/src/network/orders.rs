//! The orders that take more than one choice to carry out, worked out from
//! the ship's state each round: withdrawing by jump, the captain's boosts,
//! the computer's loadout, and the sensor operators' verbs.
//!
//! The network decides *whether*; this module decides *how*, from what is
//! true now. One case is not left to the network: an escaping ship that is
//! clear to jump leaves ([`jump_when_clear`]).
//!
//! A withdrawal, for instance, is a standing order: while the network keeps
//! choosing it, each round does whatever is still outstanding -- start Jump
//! Control, burn out of the gravity well, have the engineers shut systems
//! down so the drive is powered the round the ship is clear, then make the
//! jump check. The ship's state is the order's memory.

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::wildcard_enum_match_arm)]

use crate::commander::REPAIR_PRIORITY;
use crate::observation::Observation;
use callisto::entity::{Entity, Vec3, DELTA_TIME_F64, G};
use callisto::ship::{BridgeStation, Goal, PowerSystem, Ship};
use callisto::software::{Software, SoftwareKind};
use callisto::tactics::{Boost, EngineerVerb, Flight, Helm, Intent, SensorVerb, SoftwareOrder};
use cgmath::InnerSpace;

/// A ship must be this many of a body's radii from it to jump: 100
/// diameters.
pub const JUMP_RADII: f64 = 200.0;

/// What the captain's boosts go to, in the order the network ranks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
  /// Every mount's attack.
  Guns,
  /// The pilot's dodge.
  Defence,
  /// The search for ships not yet found, and the sensor operators' actions.
  Detection,
}

/// Every ranking of the three, as the captain head numbers them.
pub const RANKINGS: [[Focus; 3]; 6] = [
  [Focus::Guns, Focus::Defence, Focus::Detection],
  [Focus::Guns, Focus::Detection, Focus::Defence],
  [Focus::Defence, Focus::Guns, Focus::Detection],
  [Focus::Defence, Focus::Detection, Focus::Guns],
  [Focus::Detection, Focus::Guns, Focus::Defence],
  [Focus::Detection, Focus::Defence, Focus::Guns],
];

/// The captain's boosts, most wanted first: each focus in turn, expanded into
/// the rolls it covers this round. The captain's check decides how many land.
#[must_use]
pub fn captain_boosts(ship: &Ship, view: &Observation, ranking: [Focus; 3], dodging: bool) -> Vec<Boost> {
  let blips: Vec<&str> = view.blips.iter().map(|blip| blip.name.as_str()).collect();
  ranking
    .iter()
    .flat_map(|focus| match focus {
      Focus::Guns => (0..ship.weapons().len()).map(|mount| Boost::Fire { mount }).collect::<Vec<_>>(),
      Focus::Defence => {
        if dodging {
          vec![Boost::Dodge]
        } else {
          vec![]
        }
      }
      Focus::Detection => blips
        .iter()
        .map(|target| Boost::Detection {
          target: (*target).to_string(),
        })
        .chain((0..ship.get_crew().sensor_operators()).map(|operator| Boost::Sensor { operator }))
        .collect(),
    })
    .collect()
}

/// What a sensor operator does, as the sensor-order heads number it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensorOrder {
  Lock,
  JamComms,
  JamMissiles,
}

pub const SENSOR_ORDERS: [SensorOrder; 3] = [SensorOrder::Lock, SensorOrder::JamComms, SensorOrder::JamMissiles];

/// A sensor operator's verb, if the order can be given: lock and jam comms
/// need a target.
#[must_use]
pub fn sensor_verb(order: SensorOrder, target: Option<&str>) -> Option<SensorVerb> {
  match (order, target) {
    (SensorOrder::Lock, Some(target)) => Some(SensorVerb::Lock {
      target: target.to_string(),
    }),
    (SensorOrder::JamComms, Some(target)) => Some(SensorVerb::JamComms {
      target: target.to_string(),
    }),
    (SensorOrder::JamMissiles, _) => Some(SensorVerb::JamMissiles),
    _ => None,
  }
}

/// Missiles in flight at one of this ship's side, which a jammer could spoil.
#[must_use]
pub fn missiles_inbound(view: &Observation) -> usize {
  let ours: Vec<&str> = view.own.iter().map(Entity::get_name).collect();
  missiles_in(view.missiles.iter().filter(|missile| ours.contains(&missile.target.as_str())))
}

/// How many missiles are in these salvoes.
///
/// A launch flies as one salvo carrying its count, where every missile used
/// to be its own object. Every feature the network reads counts missiles,
/// as it always did, not the objects they fly in.
pub fn missiles_in<'a>(salvoes: impl IntoIterator<Item = &'a callisto::missile::Missile>) -> usize {
  salvoes.into_iter().map(|missile| usize::from(missile.count)).sum()
}

/// How the computer is loaded, as the computer head numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Computer {
  /// The design's full loadout: the most protection, nothing spare, so no
  /// sensor hand-off either way.
  Fight,
  /// One point kept spare, by stopping the cheapest program that frees it,
  /// so the ship can receive a hand-off -- and send one, if her posture
  /// shares.
  Link,
}

/// What a ship faces and can do this round, as far as its software cares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Situation {
  /// An enemy gun can reach us now, or will a band closer.
  pub guns_on_us: bool,
  /// Our guns can reach an enemy now, or will a band closer.
  pub gun_targets: bool,
  /// We carry launchers and there is an enemy to launch at.
  pub launching: bool,
  /// Missiles are in flight at our side, or an enemy in sight carries
  /// launchers.
  pub missiles: bool,
  /// Missiles are in flight at our side right now.
  pub inbound: bool,
  /// An enemy in sight carries a weapon one of our screens works against.
  pub screen_threat: bool,
  /// Other ships fight alongside this one.
  pub company: bool,
}

/// Read a ship's situation off what its side can see.
#[must_use]
pub fn situation(ship: &Ship, view: &Observation) -> Situation {
  use callisto::ship::{ScreenType, WeaponType};
  let launcher =
    |weapon: &callisto::ship::Weapon| weapon.has_kind(WeaponType::Missile) || weapon.has_kind(WeaponType::Torpedo);
  let enemies = view.enemies();
  // The band a contact is in from this ship, and the one inside it: software
  // started now runs as the range closes.
  let near = |contact: &crate::observation::Contact, band: callisto::ship::Range| {
    let actual = callisto::tactics::band_at((ship.get_position() - contact.position).magnitude());
    band == actual || (band as u8) + 1 == actual as u8
  };
  let bears = |odds: &[callisto::tactics::BandOdds], contact: &crate::observation::Contact| {
    odds
      .iter()
      .any(|band| near(contact, band.band) && band.mounts > 0 && !band.missiles_only)
  };
  let engaged = |ours: bool| {
    enemies.iter().any(|contact| {
      view
        .engagement(ship.get_name(), &contact.name)
        .is_some_and(|engagement| bears(if ours { &engagement.we_hit } else { &engagement.they_hit }, contact))
    })
  };
  let inbound = missiles_inbound(view) > 0;
  let screens = &ship.design.screens;
  let screen_threat = enemies.iter().any(|contact| {
    contact.weapons.iter().any(|weapon| {
      (weapon.has_kind(WeaponType::Meson) && screens.contains(&ScreenType::Meson))
        || (weapon.has_kind(WeaponType::Fusion) && screens.contains(&ScreenType::NuclearDamper))
    })
  });
  Situation {
    guns_on_us: engaged(false),
    gun_targets: engaged(true),
    launching: !enemies.is_empty() && ship.weapons().iter().any(launcher),
    missiles: inbound || enemies.iter().any(|contact| contact.weapons.iter().any(launcher)),
    inbound,
    screen_threat,
    company: view.own.len() + view.allies.len() > 1,
  }
}

/// The order software is started in, most pressing first: crew for the
/// mounts and screens, then the dodge, then our own guns, then missiles
/// each way, then the squadron. See `docs/naval_doctrine.md`.
const SOFTWARE_PRIORITY: [SoftwareKind; 11] = [
  SoftwareKind::VirtualGunner,
  SoftwareKind::ScreenOptimiser,
  SoftwareKind::Evade,
  SoftwareKind::AdvancedFireControl,
  SoftwareKind::FireControl,
  SoftwareKind::ElectronicWarfare,
  SoftwareKind::BroadSpectrumEw,
  SoftwareKind::LaunchSolution,
  SoftwareKind::PointDefence,
  SoftwareKind::BattleNetwork,
  SoftwareKind::AutoRepair,
];

/// Whether a package has work to do in this situation. A package the rule
/// does not know is never pressing: it runs if there is room.
fn relevant(ship: &Ship, kind: SoftwareKind, now: Situation) -> bool {
  use callisto::ship::WeaponMount;
  let crew = ship.get_crew();
  let empty_screens = (0..ship.design.screens.len()).any(|index| !crew.has_screen_gunner(index));
  match kind {
    // A virtual gunner fills whatever is empty: a mount with something to
    // shoot or swat, or a screen with something to stop.
    SoftwareKind::VirtualGunner => {
      let empty_mounts = ship
        .weapons()
        .iter()
        .enumerate()
        .any(|(index, weapon)| !matches!(weapon.mount, WeaponMount::Battery(_)) && !crew.has_gunner(index));
      (empty_mounts && (now.gun_targets || now.launching || now.inbound)) || (empty_screens && now.screen_threat)
    }
    SoftwareKind::ScreenOptimiser => empty_screens && now.screen_threat,
    SoftwareKind::Evade => now.guns_on_us,
    SoftwareKind::AdvancedFireControl | SoftwareKind::FireControl => now.gun_targets,
    SoftwareKind::ElectronicWarfare | SoftwareKind::BroadSpectrumEw => now.missiles,
    SoftwareKind::LaunchSolution => now.launching,
    SoftwareKind::PointDefence => now.company && now.inbound,
    SoftwareKind::BattleNetwork => now.company,
    _ => false,
  }
}

/// The Jump Control a ship runs to jump.
///
/// # Arguments
/// * `ship` - The ship.
///
/// # Returns
/// The highest level she carries, or `None` if she carries none.
fn jump_control(ship: &Ship) -> Option<Software> {
  ship
    .software
    .iter()
    .copied()
    .filter(|package| package.kind == SoftwareKind::JumpControl)
    .max_by_key(|package| package.level)
}

/// What the computer should run. Packages with work to do this round are
/// started first, in `SOFTWARE_PRIORITY` order, each if it still fits; what
/// Bandwidth is left goes to the rest in the same order. Jump Control comes
/// first of all when withdrawing, and is otherwise left off, as Anti-Hijack
/// always is: it guards against boarders, who never come in a space fight
/// (the ship starts with it off for the same reason; see Callisto's FAQ).
fn wanted_software(ship: &Ship, now: Situation, mode: Computer, withdrawing: bool) -> Vec<Software> {
  let capacity = ship.processing();
  let rank = |package: &Software| {
    SOFTWARE_PRIORITY
      .iter()
      .position(|kind| *kind == package.kind)
      .unwrap_or(SOFTWARE_PRIORITY.len())
  };
  let mut paid: Vec<Software> = ship
    .software
    .iter()
    .copied()
    .filter(|package| {
      !package.always_running() && !matches!(package.kind, SoftwareKind::JumpControl | SoftwareKind::AntiHijack)
    })
    .collect();
  // A stable sort: packages the rule does not rank keep the design's order.
  paid.sort_by_key(|package| (!relevant(ship, package.kind, now), rank(package)));
  let mut wanted: Vec<Software> = ship.software.iter().copied().filter(Software::always_running).collect();
  let mut used = 0;
  if withdrawing {
    if let Some(jump) = jump_control(ship) {
      used += ship.bandwidth_cost(jump);
      wanted.push(jump);
    }
  }
  let mut loaded: Vec<Software> = Vec::new();
  for package in paid {
    // The optimiser angles screens a virtual gunner is not at; with one
    // running there is nothing left for it to do.
    if package.kind == SoftwareKind::ScreenOptimiser
      && loaded.iter().any(|running| running.kind == SoftwareKind::VirtualGunner)
    {
      continue;
    }
    let cost = ship.bandwidth_cost(package);
    if used + cost <= capacity {
      used += cost;
      loaded.push(package);
    }
  }
  if mode == Computer::Link && !withdrawing && used >= capacity {
    // Drop the cheapest program that frees a point.
    if let Some(cheapest) = loaded
      .iter()
      .enumerate()
      .filter(|(_, package)| ship.bandwidth_cost(**package) > 0)
      .min_by_key(|(_, package)| ship.bandwidth_cost(**package))
      .map(|(index, _)| index)
    {
      loaded.remove(cheapest);
    }
  }
  wanted.extend(loaded);
  wanted
}

/// The software orders that bring the computer to what is wanted: stops for
/// what should not run, starts for what should.
#[must_use]
pub fn software_orders(ship: &Ship, view: &Observation, mode: Computer, withdrawing: bool) -> Vec<SoftwareOrder> {
  let wanted = wanted_software(ship, situation(ship, view), mode, withdrawing);
  let running = &ship.software_running;
  let stops = running
    .iter()
    .filter(|package| !package.always_running() && !wanted.iter().any(|w| w.kind == package.kind))
    .map(|package| SoftwareOrder {
      program: package.kind,
      running: false,
    });
  let starts = wanted
    .iter()
    .filter(|package| !running.iter().any(|r| r.kind == package.kind))
    .map(|package| SoftwareOrder {
      program: package.kind,
      running: true,
    });
  stops.chain(starts).collect()
}

/// Whether the side's goal lets a ship withdraw at all. Only Escape does:
/// for every other goal, leaving is never the job. (Left open, the order was
/// a loophole: its helm burns straight out of the well, away from the fight,
/// cutting the damage taken while rarely ending the game as a flight.)
#[must_use]
pub fn goal_allows_withdrawal(goal: Goal) -> bool {
  goal == Goal::Escape
}

/// Whether a ship could ever jump out of this fight: a working jump drive,
/// fuel for a jump-1, an engineer, astrogation and the computer up, and room
/// on the computer for Jump Control. Whether she is clear of gravity wells
/// and powered is for the withdrawal to see to.
#[must_use]
pub fn can_withdraw(ship: &Ship) -> bool {
  ship.design.jump > 0
    && ship.current_jump > 0
    // Fuel for a jump-1. (The engine's jump range counts Jump Control too,
    // which a withdrawal starts itself.)
    && ship.fuel_per_jump_number() > 0
    && ship.current_fuel >= ship.fuel_per_jump_number()
    && !ship.get_crew().engineers().is_empty()
    && ship.station_working(BridgeStation::Astrogation)
    && ship.station_working(BridgeStation::Computer)
    // Jump Control plots the jump: without room to run it there is none.
    && jump_control(ship).is_some_and(|jump| ship.bandwidth_cost(jump) <= ship.processing())
    // Power enough for the drive, now or once the engineers have shut down
    // what they can.
    && (ship.jump_powered() || !shutdowns(ship).is_empty())
}

/// How far a ship still has to go to be clear to jump, and the body she is
/// clearing: none when she is clear already.
#[must_use]
pub fn well(ship: &Ship, view: &Observation) -> Option<(f64, Vec3)> {
  let here = ship.get_position();
  view
    .planets
    .iter()
    .map(|planet| {
      let centre = planet.get_position();
      (JUMP_RADII * planet.radius - (here - centre).magnitude(), centre)
    })
    .filter(|(short, _)| *short > 0.0)
    .max_by(|a, b| a.0.total_cmp(&b.0))
}

/// Rounds until the ship is clear of the well, burning straight out of it at
/// `thrust` (m/s²) on top of the speed she already has outward.
fn rounds_to_clear(short: f64, outward_speed: f64, thrust: f64) -> f64 {
  let time = if thrust > 0.0 {
    (-outward_speed + (outward_speed * outward_speed + 2.0 * thrust * short).sqrt()) / thrust
  } else if outward_speed > 0.0 {
    short / outward_speed
  } else {
    f64::INFINITY
  };
  time / DELTA_TIME_F64
}

/// The systems to shut down, in order, until the jump drive is powered:
/// weapons, then sensors, then the manoeuvre drive. Empty if it is powered.
#[must_use]
pub fn shutdowns(ship: &Ship) -> Vec<PowerSystem> {
  let Some(jump) = ship.power_line(PowerSystem::Jump) else {
    return vec![];
  };
  let lines = ship.power_lines();
  let running: u32 = lines.iter().filter(|line| !line.on_demand).map(|line| line.received).sum();
  let mut spare = ship.available_power().saturating_sub(running);
  let mut order: Vec<_> = lines
    .iter()
    .filter(|line| line.online && !line.on_demand && line.received > 0)
    .filter(|line| {
      matches!(
        line.system,
        PowerSystem::Weapon(_) | PowerSystem::Screens(_) | PowerSystem::Sensors | PowerSystem::Maneuver
      )
    })
    .collect();
  order.sort_by_key(|line| match line.system {
    PowerSystem::Weapon(_) | PowerSystem::Screens(_) => 0,
    PowerSystem::Sensors => 1,
    _ => 2,
  });
  let mut shut = Vec::new();
  for line in order {
    if spare >= jump.draw {
      break;
    }
    spare += line.received;
    shut.push(line.system);
  }
  if spare >= jump.draw {
    shut
  } else {
    // Not even everything would do it: nothing to be gained by trying.
    vec![]
  }
}

/// A withdrawal's orders for this round.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Withdrawal {
  /// The helm, while the ship is still inside a gravity well: straight out.
  pub helm: Option<Helm>,
  /// One verb per engineer.
  pub engineering: Vec<EngineerVerb>,
}

/// This round's part of jumping out.
#[must_use]
pub fn withdraw(ship: &Ship, view: &Observation) -> Withdrawal {
  let engineers = ship.get_crew().engineers().len();
  let repair = EngineerVerb::Repair {
    priority: REPAIR_PRIORITY.to_vec(),
  };
  let clearing = well(ship, view);
  let thrust = f64::from(ship.max_acceleration()) * G;
  let shut = shutdowns(ship);
  let needed_rounds = shut.len().div_ceil(engineers.max(1)) as f64 + 1.0;
  let (helm, rounds, coasting_clear) = match clearing {
    None => (None, 0.0, true),
    Some((short, centre)) => {
      let out = (ship.get_position() - centre).normalize();
      let outward_speed = ship.get_velocity().dot(out);
      // Aim well past the edge so the burn is still outward when she crosses.
      let target = ship.get_position() + out * (short * 1.5 + 1_000_000.0);
      // The drive can go off once she will coast clear in the time the other
      // shutdowns still need.
      let coasting = outward_speed > 0.0 && short / outward_speed / DELTA_TIME_F64 <= needed_rounds;
      (
        Some(Helm::Station {
          position: [target.x, target.y, target.z],
        }),
        rounds_to_clear(short, outward_speed, thrust),
        coasting,
      )
    }
  };
  let jump_ready = clearing.is_none() && shut.is_empty() && ship.jump_powered();
  let mut engineering = Vec::new();
  if jump_ready {
    engineering.push(EngineerVerb::Jump);
  } else if rounds <= needed_rounds {
    // Shut down what the jump needs, the drive only once she will be clear
    // without it.
    engineering.extend(
      shut
        .iter()
        .filter(|system| **system != PowerSystem::Maneuver || coasting_clear)
        .take(engineers)
        .map(|system| EngineerVerb::Power {
          system: *system,
          online: false,
        }),
    );
  }
  engineering.resize(engineers, repair);
  Withdrawal { helm, engineering }
}

/// Has every escaping ship leave as soon as she can: one that is clear of
/// every jump limit, and able to jump, gets the orders of a withdrawal
/// whatever the network chose for her. Until she is clear the network's own
/// orders stand. It has little training in jumping out, and would stay and
/// fight.
///
/// # Arguments
/// * `intents` - The side's orders for the round by ship name, changed in place.
/// * `ordered` - The goal set for all these ships in place of their own, by a
///   commander's orders or by training. `None` goes by each ship's own goal,
///   so an escort told to fight stays when the ships she guards leave.
/// * `view` - What the side sees, its own ships included.
pub fn jump_when_clear(intents: &mut [(String, Intent)], ordered: Option<Goal>, view: &Observation) {
  for (name, intent) in intents {
    let Some(ship) = view.own.iter().find(|ship| ship.get_name() == name) else {
      continue;
    };
    let goal = ordered.or(ship.goal).unwrap_or_default();
    if !goal_allows_withdrawal(goal) || well(ship, view).is_some() || !can_withdraw(ship) {
      continue;
    }
    intent.engineering = withdraw(ship, view).engineering;
    intent.software = software_orders(ship, view, Computer::Fight, true);
    // Craft launched now would be left behind.
    if matches!(intent.flight, Some(Flight::Launch { .. })) {
      intent.flight = None;
    }
    hold_unpowered_mounts(ship, intent);
  }
}

/// Takes the mounts a ship has switched off out of her fire orders, so that
/// her gunners don't try them.
///
/// # Arguments
/// * `ship` - The ship.
/// * `intent` - Her orders, changed in place.
fn hold_unpowered_mounts(ship: &Ship, intent: &mut Intent) {
  let online = |mount: usize| ship.is_online(PowerSystem::Weapon(mount));
  let mounts = ship.weapons().len();
  if (0..mounts).all(online) {
    return;
  }
  for engage in &mut intent.fire {
    // No mounts named means all of them.
    if engage.weapons.is_empty() {
      engage.weapons = (0..mounts).collect();
    }
    engage.weapons.retain(|mount| online(*mount));
  }
  intent.fire.retain(|engage| !engage.weapons.is_empty());
}

/// When not withdrawing: bring back anything a withdrawal shut down, weapons
/// first, then repair.
#[must_use]
pub fn restore(ship: &Ship) -> Vec<EngineerVerb> {
  let engineers = ship.get_crew().engineers().len();
  let mut offline: Vec<PowerSystem> = ship
    .offline()
    .iter()
    .copied()
    .filter(|system| {
      matches!(
        system,
        PowerSystem::Weapon(_) | PowerSystem::Screens(_) | PowerSystem::Sensors | PowerSystem::Maneuver
      )
    })
    .collect();
  offline.sort_by_key(|system| match system {
    PowerSystem::Weapon(_) | PowerSystem::Screens(_) => 0,
    PowerSystem::Maneuver => 1,
    _ => 2,
  });
  let mut verbs: Vec<EngineerVerb> = offline
    .into_iter()
    .take(engineers)
    .map(|system| EngineerVerb::Power { system, online: true })
    .collect();
  verbs.resize(
    engineers.max(1),
    EngineerVerb::Repair {
      priority: REPAIR_PRIORITY.to_vec(),
    },
  );
  verbs
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use callisto::entity::Vec3;
  use callisto::ship::{Ship, ShipDesignTemplate};
  use callisto::software::{Software, SoftwareKind};
  use cgmath::Zero;

  use super::{wanted_software, Computer, Situation};

  /// Anti-Hijack listed ahead of Evade must not crowd Evade out.
  #[test]
  fn a_fighting_ship_leaves_anti_hijack_off() {
    let design = Arc::new(ShipDesignTemplate {
      name: "Rider".to_string(),
      displacement: 50_000,
      hull: 27_500,
      computer: 25,
      software: vec![
        Software::new(SoftwareKind::AntiHijack, 2),
        Software::new(SoftwareKind::Evade, 2),
        Software::new(SoftwareKind::BattleNetwork, 1),
      ],
      ..ShipDesignTemplate::default()
    });
    let ship = Ship::new("Rider".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    let wanted = wanted_software(&ship, Situation::default(), Computer::Fight, false);
    let kinds: Vec<SoftwareKind> = wanted.iter().map(|package| package.kind).collect();
    assert!(!kinds.contains(&SoftwareKind::AntiHijack), "{kinds:?}");
    assert!(kinds.contains(&SoftwareKind::Evade), "{kinds:?}");
    assert!(kinds.contains(&SoftwareKind::BattleNetwork), "{kinds:?}");
  }
  /// A battle rider like the refitted Hadrian: screens left to a Virtual
  /// Gunner, guns crewed, and more software than Bandwidth.
  fn rider() -> Ship {
    let mut crew = callisto::crew::Crew::new();
    crew.add_gunnery(2);
    crew.add_gunnery(2);
    rider_crewed_by(crew)
  }

  fn rider_crewed_by(crew: callisto::crew::Crew) -> Ship {
    use callisto::ship::{BaySize, ScreenType, Weapon, WeaponMount, WeaponType};
    let design = Arc::new(ShipDesignTemplate {
      name: "Rider".to_string(),
      displacement: 50_000,
      hull: 27_500,
      computer: 100,
      weapons: vec![
        Weapon::single(WeaponType::Meson, WeaponMount::Bay(BaySize::Large)),
        Weapon::single(WeaponType::Missile, WeaponMount::Bay(BaySize::Medium)),
      ],
      screens: vec![ScreenType::Meson; 350],
      software: [
        (SoftwareKind::AutoRepair, 2),
        (SoftwareKind::LaunchSolution, 3),
        (SoftwareKind::ElectronicWarfare, 2),
        (SoftwareKind::BroadSpectrumEw, 0),
        (SoftwareKind::ScreenOptimiser, 0),
        (SoftwareKind::BattleNetwork, 1),
        (SoftwareKind::AdvancedFireControl, 2),
        (SoftwareKind::Evade, 2),
        (SoftwareKind::VirtualGunner, 2),
      ]
      .into_iter()
      .map(|(kind, level)| Software::new(kind, level))
      .collect(),
      ..ShipDesignTemplate::default()
    });
    Ship::new("Rider".to_string(), Vec3::zero(), Vec3::zero(), &design, Some(crew), None)
  }

  fn kinds(ship: &Ship, now: Situation) -> Vec<SoftwareKind> {
    wanted_software(ship, now, Computer::Fight, false)
      .iter()
      .map(|package| package.kind)
      .collect()
  }

  /// Facing mesons, the screens are crewed first, then the dodge and the
  /// guns; missiles each way get what is left, which is nothing.
  #[test]
  fn against_mesons_the_screens_are_crewed_first() {
    let now = Situation {
      guns_on_us: true,
      gun_targets: true,
      launching: true,
      missiles: true,
      screen_threat: true,
      company: true,
      ..Situation::default()
    };
    assert_eq!(
      kinds(&rider(), now),
      [
        SoftwareKind::VirtualGunner,
        SoftwareKind::Evade,
        SoftwareKind::AdvancedFireControl,
        SoftwareKind::BattleNetwork,
      ]
    );
  }

  /// With no meson in sight the Virtual Gunner has nothing to do -- the guns
  /// are crewed -- so its Bandwidth goes to missiles and jamming.
  #[test]
  fn without_mesons_the_bandwidth_goes_to_missiles() {
    let now = Situation {
      guns_on_us: true,
      gun_targets: true,
      launching: true,
      missiles: true,
      company: true,
      ..Situation::default()
    };
    let wanted = kinds(&rider(), now);
    assert_eq!(
      wanted[..6],
      [
        SoftwareKind::Evade,
        SoftwareKind::AdvancedFireControl,
        SoftwareKind::ElectronicWarfare,
        SoftwareKind::BroadSpectrumEw,
        SoftwareKind::LaunchSolution,
        SoftwareKind::BattleNetwork,
      ]
    );
    assert!(!wanted.contains(&SoftwareKind::VirtualGunner), "{wanted:?}");
  }

  /// A Virtual Gunner that crews the guns is needed whenever they have
  /// something to shoot, mesons or no.
  #[test]
  fn a_virtual_gunner_at_the_guns_runs_when_they_have_targets() {
    let ship = rider_crewed_by(callisto::crew::Crew::new());
    let now = Situation {
      gun_targets: true,
      ..Situation::default()
    };
    assert_eq!(kinds(&ship, now)[0], SoftwareKind::VirtualGunner);
  }

  /// The optimiser angles the screens when the Virtual Gunner cannot run.
  #[test]
  fn the_screen_optimiser_stands_in_when_the_virtual_gunner_does_not_fit() {
    let mut ship = rider();
    ship.current_computer = 40;
    let now = Situation {
      screen_threat: true,
      ..Situation::default()
    };
    let wanted = kinds(&ship, now);
    assert_eq!(wanted[0], SoftwareKind::ScreenOptimiser);
    assert!(!wanted.contains(&SoftwareKind::VirtualGunner), "{wanted:?}");
  }
}
