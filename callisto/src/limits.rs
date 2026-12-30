//! The largest values the game works with.
//!
//! They sit well above anything a scenario needs. The methods that carry out an
//! action check them before they change anything.

use cgmath::InnerSpace;

use crate::entity::Vec3;
use crate::ship::{Magazine, Weapon, WeaponMount, WeaponType};
use crate::warhead::Warhead;

/// The furthest anything may be from the system's origin, in metres: about
/// twice as far out as Neptune.
pub const MAX_DISTANCE: f64 = 1e13;

/// The fastest anything may move, in m/s: about 3% of the speed of light.
pub const MAX_SPEED: f64 = 1e7;

/// The hardest burn a course may be plotted with, in m/s^2: about 1,000 G.
pub const MAX_ACCELERATION: f64 = 1e4;

/// The largest radius of a planet or star, in metres: a red supergiant.
pub const MAX_PLANET_RADIUS: f64 = 2e12;

/// The largest mass of a planet or star, in kilograms: about 500 Suns.
pub const MAX_PLANET_MASS: f64 = 1e33;

/// The most planets and stars in one game.
pub const MAX_PLANETS: usize = 50;

/// The most weapon mounts on one ship, counting every mount of a battery.
pub const MAX_MOUNTS: u32 = 5_000;

/// The most weapons one ship may list, counting a battery as one. Capital ships
/// need room: a Tigress-class dreadnought (High Guard p. 283) carries well over
/// a hundred mounts even once identical weapons are grouped, and a large
/// station more.
pub const MAX_SHIP_WEAPONS: usize = 256;

/// The most munitions of any one type aboard a ship: many times what the
/// largest design carries.
pub const MAX_MUNITIONS: u32 = 1_000_000;

/// The longest course the computer works out, in seconds: about four months.
pub const MAX_COURSE_SECONDS: u64 = 10_000_000;

/// The most work one course may take to fly among the planets, counted in
/// steps of flight: one for the ship and one for each planet, every ten
/// seconds. It is about three times what any course in the scenarios takes.
pub const MAX_COURSE_WORK: u64 = 10_000_000;

/// The most work finding a way onto an orbit may take, counted as for
/// [`MAX_COURSE_WORK`]. It takes more, as the way is worked out turn by turn.
pub const MAX_ORBIT_WORK: u64 = 30_000_000;

/// The most work one ship may take to look for a way to avoid a planet,
/// counted as for [`MAX_COURSE_WORK`]: about ten times what a dive at any
/// planet in the scenarios takes.
pub const MAX_AVOID_WORK: u64 = 400_000;

/// The most work all the ships in a game may take between them to look for ways
/// to avoid planets, each time they are all looked at: enough for hundreds of
/// ships diving at once.
pub const MAX_ALL_AVOID_WORK: u64 = 16_000_000;

/// The most orders one ship may have queued for a round, counting those sent
/// again to replace the ones already queued, and each boost or craft an order
/// names.
pub const MAX_SHIP_ACTIONS: usize = 2_000;

/// The most operations in one flight plan. A plan onto an orbit is the longest
/// the computer makes: a burn and a fall each turn, for up to a
/// thousand turns.
pub const MAX_PLAN_OPERATIONS: usize = 4_000;

/// The most ships that may have orders queued for a round, counted the same way.
pub const MAX_SHIPS_ORDERED: usize = 2_000;

/// The longest message a client may send, in bytes.
pub const MAX_MESSAGE_BYTES: usize = 8 << 20;

/// Check that a single value is a number no further from zero than its limit.
///
/// # Arguments
/// * `what` - What the value is, to start the error message with.
/// * `value` - The value to check.
/// * `most` - The limit, in the same units as `value`.
///
/// # Errors
/// Returns a message naming the limit if `value` is past it or isn't finite.
pub fn check_value(what: &str, value: f64, most: f64) -> Result<(), String> {
  // Not `abs() > most`, which NaN would pass.
  if value.abs() <= most {
    Ok(())
  } else {
    Err(format!("{what} is past the limit of {most:e}."))
  }
}

/// Check that a vector is no longer than its limit.
///
/// # Arguments
/// * `what` - What the vector is, to start the error message with.
/// * `value` - The vector to check.
/// * `most` - The greatest length, in the same units as `value`.
///
/// # Errors
/// Returns a message naming the limit if `value` is longer or isn't finite.
pub fn check_vector(what: &str, value: Vec3, most: f64) -> Result<(), String> {
  check_value(what, value.magnitude(), most)
}

/// Check that a ship's weapons come to no more than [`MAX_MOUNTS`] mounts.
///
/// # Arguments
/// * `weapons` - Everything the ship is to carry.
///
/// # Errors
/// Returns a message naming the limit if there are more.
pub fn check_mounts(weapons: &[Weapon]) -> Result<(), String> {
  let mounts = weapons
    .iter()
    .fold(0u32, |total, weapon| total.saturating_add(u32::from(weapon.mounts())));
  if mounts <= MAX_MOUNTS {
    Ok(())
  } else {
    Err(format!("{mounts} weapon mounts is more than the limit of {MAX_MOUNTS}."))
  }
}

/// Check that a ship carries no more than [`MAX_MUNITIONS`] of any one type of
/// munition.
///
/// # Arguments
/// * `magazine` - Everything the ship is to carry.
///
/// # Errors
/// Returns a message naming the limit if there are more.
pub fn check_magazine(magazine: &Magazine) -> Result<(), String> {
  let most = Magazine {
    sand: MAX_MUNITIONS,
    rounds: MAX_MUNITIONS,
    ..Magazine::default()
  };
  let most = [WeaponType::Missile, WeaponType::Torpedo]
    .into_iter()
    .flat_map(|kind| Warhead::for_kind(kind).iter().map(move |warhead| (kind, *warhead)))
    .fold(most, |mut most, (kind, warhead)| {
      if let Some(count) = most.count_mut(kind, warhead) {
        *count = MAX_MUNITIONS;
      }
      most
    });
  if magazine.saturating_sub(most).is_empty() {
    Ok(())
  } else {
    Err(format!(
      "A ship can't carry more than {MAX_MUNITIONS} of any one type of munition."
    ))
  }
}

/// Check that a ship lists no more than [`MAX_SHIP_WEAPONS`] weapons, and that
/// each mount holds as many guns as its kind can. Combat can't name a turret of
/// any other size.
///
/// # Arguments
/// * `weapons` - Everything the ship is to carry.
///
/// # Errors
/// Returns a message naming the limit if the list is too long, or saying how
/// many guns are in the first mount that holds the wrong number.
pub fn check_weapons(weapons: &[Weapon]) -> Result<(), String> {
  if weapons.len() > MAX_SHIP_WEAPONS {
    return Err(format!(
      "Ship has {} weapons, more than the limit of {MAX_SHIP_WEAPONS}.",
      weapons.len()
    ));
  }
  let illegal = weapons.iter().find(|weapon| match weapon.mount {
    WeaponMount::Turret => !(1..=3).contains(&weapon.guns.len()),
    WeaponMount::Barbette
    | WeaponMount::Bay(_)
    | WeaponMount::FixedMount
    | WeaponMount::Battery(_)
    | WeaponMount::Spinal { .. } => weapon.guns.len() != 1,
  });
  illegal.map_or(Ok(()), |weapon| {
    Err(format!(
      "Illegal mount holding {} weapons; a turret holds 1 to 3 and every other mount exactly 1.",
      weapon.guns.len()
    ))
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::entity::{Entities, Entity};
  use crate::ship::{get_ship_templates_snapshot, WeaponType};

  #[test]
  fn a_value_may_reach_its_limit_and_no_further() {
    for value in [0.0, 5.0, -5.0] {
      assert!(check_value("It", value, 5.0).is_ok(), "{value}");
    }
    for value in [5.1, -5.1, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
      assert!(check_value("It", value, 5.0).is_err(), "{value}");
    }
  }

  #[test]
  fn a_vector_is_judged_by_its_length() {
    assert!(check_vector("It", Vec3::new(3.0, 0.0, -4.0), 5.0).is_ok());
    assert!(check_vector("It", Vec3::new(4.0, 0.0, -4.0), 5.0).is_err());
    assert!(check_vector("It", Vec3::new(f64::MAX, f64::MAX, 0.0), 5.0).is_err());
  }

  #[test]
  fn every_mount_of_a_battery_counts() {
    let beam = Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 1);
    let half = u16::try_from(MAX_MOUNTS / 2).unwrap();
    assert!(check_mounts(&[beam.clone().times(half), beam.clone().times(half)]).is_ok());
    assert!(check_mounts(&[beam.clone().times(half), beam.clone().times(half), beam]).is_err());
  }

  #[tokio::test]
  async fn every_design_is_inside_the_limit() {
    crate::ship::config_test_ship_templates().await;
    for (name, design) in get_ship_templates_snapshot().iter() {
      assert!(check_mounts(&design.weapons).is_ok(), "{name}");
    }
  }

  /// Every ship and planet in the scenarios could be added by hand.
  #[tokio::test]
  async fn every_scenario_is_inside_the_limits() {
    crate::ship::config_test_ship_templates().await;
    let mut checked = 0;
    for file in std::fs::read_dir("scenarios").unwrap() {
      let path = file.unwrap().path();
      if path.extension().is_none_or(|extension| extension != "json") {
        continue;
      }
      let name = path.to_str().unwrap();
      let entities = Entities::load_from_file(name).await.unwrap();
      assert!(entities.planets.len() <= MAX_PLANETS, "{name}");
      for planet in entities.planets.values() {
        check_vector("Position", planet.get_position(), MAX_DISTANCE).unwrap();
        check_value("Radius", planet.radius, MAX_PLANET_RADIUS).unwrap();
        check_value("Mass", planet.mass, MAX_PLANET_MASS).unwrap();
      }
      for ship in entities.ships.values() {
        check_vector("Position", ship.get_position(), MAX_DISTANCE).unwrap();
        check_vector("Speed", ship.get_velocity(), MAX_SPEED).unwrap();
        check_mounts(ship.weapons()).unwrap();
      }
      checked += 1;
    }
    assert!(checked > 0);
  }

  #[test]
  fn a_ship_may_list_only_so_many_weapons() {
    let turret = Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 3);
    assert!(check_weapons(&vec![turret.clone(); MAX_SHIP_WEAPONS]).is_ok());
    let err = check_weapons(&vec![turret; MAX_SHIP_WEAPONS + 1]).unwrap_err();
    assert!(err.contains("more than the limit of 256"), "{err}");
  }
}
