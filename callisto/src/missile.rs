use cgmath::{InnerSpace, Zero};
use derivative::Derivative;
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, skip_serializing_none};
use ts_rs::TS;

use crate::computer::{lead_burn, TargetParams};
use crate::entity::{Entity, UpdateAction, Vec3, DELTA_TIME, DELTA_TIME_F64, G};
use crate::payloads::Vec3asVec;
use crate::ship::{FlightPlan, Ship, Weapon, WeaponMount, WeaponType};
use crate::warhead::Warhead;
use crate::{debug, info};

pub const DEFAULT_BURN: i32 = 10;
pub const IMPACT_DISTANCE: f64 = 250_000.0;

#[derive(Derivative)]
#[derivative(PartialEq)]
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, TS)]
#[skip_serializing_none]
pub struct Missile {
  name: String,
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  position: Vec3,
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  velocity: Vec3,
  pub source: String,
  pub target: String,
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  pub acceleration: Vec3,
  pub burns: i32,
  /// The launching mount with only the guns that fired, all of one type.
  /// Impact, point defence and jamming read that type from the first gun, so a
  /// torpedo does a torpedo's damage rather than a missile's. Defaulted so
  /// scenarios saved before torpedoes existed still load.
  #[serde(default = "default_launcher")]
  pub weapon: Weapon,
  /// How many missiles fly in this salvo. A launch from one mount is one
  /// salvo: one object on the plot, one guidance solve a round, one line in
  /// the results, and each missile in it still rolls its own attack on
  /// impact. Defaulted so a scenario saved when every missile flew alone
  /// still loads, each of them a salvo of one -- and written only when it is
  /// more than one, so a lone missile is on the wire as it always was.
  #[serde(default = "one_missile", skip_serializing_if = "is_one")]
  pub count: u16,
  /// The type of missile or torpedo in the salvo, all of them the same.
  #[serde(default, skip_serializing_if = "Warhead::is_standard")]
  pub warhead: Warhead,
}

fn one_missile() -> u16 {
  1
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_one(count: &u16) -> bool {
  *count == 1
}

/// A single missile rack, matching how every launch behaved before the
/// launching weapon was recorded.
fn default_launcher() -> Weapon {
  Weapon::single(WeaponType::Missile, WeaponMount::Turret)
}

impl Missile {
  /// Creates a missile salvo, already burning towards its target.
  ///
  /// # Arguments
  /// * `name` - The salvo's name, unique in its world.
  /// * `source` - The name of the ship that launched it.
  /// * `target` - The ship it flies at.
  /// * `position` - Where it starts, in metres.
  /// * `velocity` - Its velocity as it starts, in m/s.
  /// * `burns` - How many turns of propellant it has.
  /// * `weapon` - The weapon that launched it.
  /// * `count` - How many missiles fly in it. Nought is taken as one.
  /// * `warhead` - The type of missile or torpedo they are.
  ///
  /// # Returns
  /// The missile, with the first acceleration of its course.
  // Every parameter is an independent property of the launch; bundling them
  // into a struct would only move the same list one level out.
  #[allow(clippy::too_many_arguments)]
  #[must_use]
  pub fn new(
    name: String, source: String, target: &Ship, position: Vec3, velocity: Vec3, burns: i32, weapon: Weapon,
    count: u16, warhead: Warhead,
  ) -> Self {
    // We need to construct an initial route for the missile primarily so
    // it can be shown in the UX once creation of the missile returns.
    let thrust = max_acceleration(&weapon, warhead);
    let acceleration = guide(position, velocity, target, thrust).first().0;

    Missile {
      name,
      position,
      velocity,
      source,
      target: target.get_name().to_string(),
      acceleration,
      burns,
      weapon,
      count: count.max(1),
      warhead,
    }
  }

  /// How hard the missile can burn.
  ///
  /// # Returns
  /// Its acceleration, in m/s^2.
  #[must_use]
  pub fn max_acceleration(&self) -> f64 {
    max_acceleration(&self.weapon, self.warhead)
  }

  /// Names what is in the salvo.
  ///
  /// # Returns
  /// The name in lower case, such as "missile" or "nuclear torpedo".
  #[must_use]
  pub fn kind_name(&self) -> String {
    self.warhead.name(self.weapon.primary_kind())
  }

  /// How long the missile has been flying, from the propellant it has used:
  /// it burns once a round.
  ///
  /// # Returns
  /// Whole rounds since the one it was launched in, so 0 until it first moves.
  #[must_use]
  pub fn rounds_since_launch(&self) -> u32 {
    u32::try_from(DEFAULT_BURN.saturating_sub(self.burns)).unwrap_or(0)
  }

  /// Flies the missile at its target for one turn.
  ///
  /// # Arguments
  /// * `target` - The ship named by [`Missile::target`], where she is now.
  ///
  /// # Returns
  /// What became of it: an impact, or exhaustion once it is out of propellant.
  /// `None` if it flies on.
  ///
  /// # Panics
  /// Panics if the course found has two burns, which a missile's never does.
  pub fn update(&mut self, target: &Ship) -> Option<UpdateAction> {
    debug!("Updating missile {:?}", self.name);
    if self.burns > 0 {
      debug!(
        "(update) Computing path for missile {} targeting {}: End pos: {:0.0?} End vel: {:0.0?}",
        self.name,
        target.get_name(),
        target.get_position(),
        target.get_velocity()
      );

      let mut plan = guide(self.position, self.velocity, target, self.max_acceleration());

      // The computed path should be an acceleration towards the target.
      // For a missile, we should always have a single acceleration (towards the target at full thrust).
      // It might not be for full DELTA_TIME but that is okay.
      // We don't actually save the path anywhere as we will recompute each round.
      // We do save the current acceleration just for display purposes.
      let next = plan.advance_time(DELTA_TIME);

      assert!(
        !next.has_second(),
        "(missile.update) Missile {} has more than one acceleration.",
        self.name
      );

      // This is only safe because of the assertion above.
      let (accel, time) = next.first().into();
      self.acceleration = accel;

      let old_velocity: Vec3 = self.velocity;

      // Not ideal but we'll take the precision loss here in the case where
      // time is very large.
      #[allow(clippy::cast_precision_loss)]
      let time = time as f64;
      self.velocity += accel * time;
      self.position += (old_velocity + self.velocity) / 2.0 * time;
      self.burns -= 1;

      // See if we impacted.
      debug!(
        "(update) Missile {} is {:0.0} away from target {}",
        self.name,
        (self.position - target.get_position()).magnitude(),
        target.get_name()
      );

      // If our simulation went tick by tick the following guard would be correct.
      // But we do not: we move missiles then ships.  So a missile on track to impact a ship
      // part way through a turn will miss due to the imprecision of the simulation.
      // if (self.position - target.get_position()).magnitude() < IMPACT_DISTANCE {

      // So instead we assume that if time is less than the turn length, we impact!
      if time < DELTA_TIME_F64 {
        debug!("(update) Missile {} impacted target {}", self.name, target.get_name());
        Some(UpdateAction::ShipImpact {
          ship: target.get_name().to_string(),
          missile: self.name.clone(),
        })
      } else {
        None
      }
    } else {
      info!("(update) Missile {} out of propellant", self.name);
      Some(UpdateAction::ExhaustedMissile {
        name: self.name.clone(),
      })
    }
  }
}

/// Looks up how hard a type of missile or torpedo can burn.
///
/// # Arguments
/// * `weapon` - The weapon that launched it.
/// * `warhead` - Its type.
///
/// # Returns
/// Its acceleration, in m/s^2.
fn max_acceleration(weapon: &Weapon, warhead: Warhead) -> f64 {
  f64::from(warhead.rules(weapon.primary_kind()).thrust) * G
}

/// Steers a missile at its target.
///
/// # Arguments
/// * `position` - Where the missile is, in metres.
/// * `velocity` - Its velocity, in m/s.
/// * `target` - The ship it flies at.
/// * `thrust` - How hard it can burn, in m/s^2.
///
/// # Returns
/// One burn: the one that reaches the target soonest or, if she is getting
/// away faster than a missile can follow, the one that loses the least ground.
fn guide(position: Vec3, velocity: Vec3, target: &Ship, thrust: f64) -> FlightPlan {
  let params = TargetParams::new(
    position,
    target.get_position(),
    velocity,
    target.get_velocity(),
    target.get_acceleration(),
    thrust,
  );
  debug!("(guide) Computing a missile's course with params: {params:0.0?}");
  params.target_plan().unwrap_or_else(|| {
    lead_burn(
      position,
      velocity,
      thrust,
      target.get_position(),
      Some(target.get_velocity()),
      Some(target.get_acceleration()),
    )
    .plan
  })
}

/// A sentence for the results saying that missiles were launched in an earlier
/// round, so that nobody takes them for this round's orders.
///
/// # Arguments
/// * `count` - How many missiles the line is about.
/// * `rounds_ago` - Rounds since they were launched.
///
/// # Returns
/// The sentence, with a space before it, or nothing for missiles launched this
/// round.
#[must_use]
pub(crate) fn launch_note(count: u32, rounds_ago: u32) -> String {
  let they = if count == 1 { "It was" } else { "They were" };
  match rounds_ago {
    0 => String::new(),
    1 => format!(" {they} launched last round."),
    _ => format!(" {they} launched {rounds_ago} rounds ago."),
  }
}

impl Entity for Missile {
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

impl Default for Missile {
  fn default() -> Self {
    Missile {
      name: "Default Missile".to_string(),
      position: Vec3::zero(),
      velocity: Vec3::zero(),
      source: "Default Source".to_string(),
      target: "Default Target".to_string(),
      acceleration: Vec3::zero(),
      burns: 0,
      weapon: default_launcher(),
      count: 1,
      warhead: Warhead::Standard,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::entity::Vec3;
  use crate::ship::{Ship, ShipDesignTemplate};
  use cgmath::Zero;
  use std::sync::Arc;

  #[test_log::test]
  fn test_missile_basics() {
    let _ = pretty_env_logger::try_init();
    let mut missile = Missile::new(
      String::from("missile1"),
      String::from("source1"),
      &Ship::new(
        String::from("target1"),
        Vec3::zero(),
        Vec3::zero(),
        &Arc::new(ShipDesignTemplate::default()),
        None,
        None,
      ),
      Vec3::zero(),
      Vec3::zero(),
      100,
      default_launcher(),
      1,
      Warhead::Standard,
    );
    assert_eq!(missile.get_name(), "missile1");
    assert_eq!(missile.get_position(), Vec3::zero());
    assert_eq!(missile.get_velocity(), Vec3::zero());
    missile.set_name("missile2".to_string());
    missile.set_position(Vec3::new(1000.0, 2000.0, 3000.0));
    missile.set_velocity(Vec3::new(4000.0, 5000.0, 6000.0));
    assert_eq!(missile.get_name(), "missile2");
    assert_eq!(missile.get_position(), Vec3::new(1000.0, 2000.0, 3000.0));
    assert_eq!(missile.get_velocity(), Vec3::new(4000.0, 5000.0, 6000.0));
  }

  #[test]
  fn a_missile_chases_a_target_it_cannot_catch_until_it_burns_out() {
    let mut target = Ship::new(
      String::from("target"),
      Vec3::new(1.0e7, 0.0, 0.0),
      Vec3::new(1.0e5, 0.0, 0.0),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );
    // Faster than a missile, so no course ever reaches her.
    target.plan = FlightPlan::new((Vec3::new(12.0 * G, 0.0, 0.0), 1_000_000).into(), None);
    let mut missile = Missile::new(
      String::from("missile"),
      String::from("source"),
      &target,
      Vec3::zero(),
      Vec3::zero(),
      DEFAULT_BURN,
      default_launcher(),
      1,
      Warhead::Standard,
    );
    for _ in 0..DEFAULT_BURN {
      assert!(missile.update(&target).is_none());
      assert!((missile.acceleration.x - missile.max_acceleration()).abs() < 1e-6);
      let velocity = target.get_velocity();
      target.set_velocity(velocity + target.get_acceleration() * DELTA_TIME_F64);
      target.set_position(target.get_position() + (velocity + target.get_velocity()) / 2.0 * DELTA_TIME_F64);
    }
    assert!(matches!(missile.update(&target), Some(UpdateAction::ExhaustedMissile { .. })));
  }

  #[test]
  fn a_missile_saved_before_salvos_is_a_salvo_of_one() {
    let json = r#"{"name":"A::B::0","position":[0,0,0],"velocity":[0,0,0],"source":"A","target":"B",
      "acceleration":[0,0,0],"burns":3}"#;
    let missile: Missile = serde_json::from_str(json).unwrap();
    assert_eq!(missile.count, 1);
    let round_trip: Missile = serde_json::from_str(&serde_json::to_string(&missile).unwrap()).unwrap();
    assert_eq!(round_trip.count, 1);
    assert!(
      !serde_json::to_string(&missile).unwrap().contains("count"),
      "a lone missile is written as before"
    );

    let salvo = Missile { count: 12, ..missile };
    let json = serde_json::to_string(&salvo).unwrap();
    assert!(json.contains(r#""count":12"#), "{json}");
    assert_eq!(serde_json::from_str::<Missile>(&json).unwrap().count, 12);
  }
}
