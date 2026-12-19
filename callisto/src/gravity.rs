//! Gravity: the pull of planets, moons and stars on a ship, and how a ship's
//! flight computer flies through it.
//!
//! Everything that moves a ship near a body goes through [`fly`], so the turn
//! update, a plotted course and a look ahead for danger all agree about where
//! she ends up.
//!
//! **Compensation.** A ship whose drive and computer work burns against the
//! pull as she goes, so a plotted course keeps the shape it has in empty
//! space. The burn comes out of her thrust: a 2 G ship in a 0.5 G field has
//! 1.5 G left to manoeuvre with. Where the pull and her plan together ask for
//! more than the drive has, the drive gives all it has and she falls short of
//! her course. A ship with no working drive is not compensated at all and
//! falls.
//!
//! **Impact.** A ship whose path meets a body's surface has crashed.
//!
//! Far from every body the pull is ignored ([`FIELD_FLOOR`]), so a fight in
//! deep space is flown exactly as it was before gravity.

use cgmath::{InnerSpace, Zero};
use serde::Serialize;
use serde_with::serde_as;

use crate::entity::{Entity, Vec3, G};
use crate::payloads::Vec3asVec;
use crate::planet::Planet;

/// The Gravitational Constant, in m^3 / (kg s^2).
const G_CONST: f64 = 6.673e-11;

/// A pull weaker than this, in m/s^2, is ignored: 0.01 G moves a ship 6 km
/// in a turn, which is nothing at the ranges ships fight at.
pub const FIELD_FLOOR: f64 = 0.01 * G;

/// The longest step, in seconds, a ship is flown in while a body pulls on her.
const STEP: f64 = 10.0;

/// A body that pulls: where it is as a flight starts and how it moves.
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
  pub name: String,
  /// Where the body is as the flight starts.
  pub position: Vec3,
  /// How the body moves, taken as steady over the flight.
  pub velocity: Vec3,
  /// The Gravitational Constant times the body's mass, in m^3/s^2.
  pub mu: f64,
  pub radius: f64,
}

impl Body {
  /// The body a planet is as a turn starts, from the planet as that turn
  /// ends `turn` seconds later (planets are moved before ships are).
  #[must_use]
  pub fn at_turn_start(planet: &Planet, turn: f64) -> Self {
    Body {
      name: planet.get_name().to_string(),
      position: planet.get_position() - planet.get_velocity() * turn,
      velocity: planet.get_velocity(),
      mu: G_CONST * planet.mass,
      radius: planet.radius,
    }
  }

  /// Where the body is `time` seconds into the flight.
  #[must_use]
  pub fn position_at(&self, time: f64) -> Vec3 {
    self.position + self.velocity * time
  }

  /// How far from the body's centre its pull is worth counting: where it
  /// falls to [`FIELD_FLOOR`], or the surface if that is further out.
  #[must_use]
  pub fn reach(&self) -> f64 {
    (self.mu / FIELD_FLOOR).sqrt().max(self.radius)
  }

  /// The distance from the body's centre at which it pulls at `accel` m/s^2,
  /// or `None` where that is under the surface.
  #[must_use]
  pub fn radius_of_pull(&self, accel: f64) -> Option<f64> {
    let radius = (self.mu / accel).sqrt();
    (accel > 0.0 && radius > self.radius).then_some(radius)
  }
}

/// The pull, in m/s^2, of `bodies` on a ship at `at`, `time` seconds into a
/// flight. Bodies out of [`Body::reach`] do not count.
#[must_use]
pub fn field(bodies: &[Body], at: Vec3, time: f64) -> Vec3 {
  bodies
    .iter()
    .map(|body| {
      let to_body = body.position_at(time) - at;
      let distance = to_body.magnitude().max(body.radius);
      if distance > body.reach() {
        Vec3::zero()
      } else {
        to_body.normalize_to(body.mu / (distance * distance))
      }
    })
    .fold(Vec3::zero(), |sum, pull| sum + pull)
}

/// Whether a ship starting at `position` could come within reach of any of
/// `bodies` over `time` seconds, moving at `speed` and burning at up to
/// `accel`. Where she cannot, gravity has no part in her flight.
#[must_use]
pub fn within_reach(bodies: &[Body], position: Vec3, speed: f64, accel: f64, time: f64) -> bool {
  let travel = speed * time + accel * time * time / 2.0;
  bodies.iter().any(|body| {
    let drift = body.velocity.magnitude() * time;
    (body.position - position).magnitude() - travel - drift <= body.reach()
  })
}

/// What gravity is doing to a ship where she is now, for her crew to see.
/// Worked out as the world is sent to clients and never stored.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GravityReport {
  /// The body pulling hardest on her.
  pub body: String,
  /// Her height above that body's surface, in metres.
  pub height: f64,
  /// The pull of every body together, in G.
  pub pull: f64,
  /// The counter-burn her computer makes to hold her course against it, in G:
  /// the pull, or all her drive has if that is less. Zero when she cannot burn.
  pub burn: f64,
  /// The thrust she has, in G, before the counter-burn.
  pub thrust: f64,
}

impl GravityReport {
  /// What gravity does to a ship at `at` among `bodies` as they are now, with
  /// `thrust` m/s^2 of drive, or `None` for a ship that cannot burn. `None`
  /// where no body pulls on her enough to count.
  #[must_use]
  pub fn at(bodies: &[Body], at: Vec3, thrust: Option<f64>) -> Option<Self> {
    let pull = field(bodies, at, 0.0);
    if pull.magnitude() < FIELD_FLOOR {
      return None;
    }
    let (body, _) = bodies
      .iter()
      .map(|body| {
        let distance = (body.position - at).magnitude().max(body.radius);
        (body, body.mu / (distance * distance))
      })
      .max_by(|(_, a), (_, b)| a.total_cmp(b))?;
    let thrust = thrust.unwrap_or(0.0);
    Some(GravityReport {
      body: body.name.clone(),
      height: (body.position - at).magnitude() - body.radius,
      pull: pull.magnitude() / G,
      burn: pull.magnitude().min(thrust) / G,
      thrust: thrust / G,
    })
  }
}

/// Where a ship will be at the end of next turn if she flies her plan, for
/// drawing: each point is relative to where she is now, in metres. Worked out
/// by flying the turn on a copy of her, so it is what the turn will do.
#[serde_as]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NextTurn {
  /// Where she would be coasting, her drive and the bodies left out.
  #[serde_as(as = "Vec3asVec")]
  pub coast: Vec3,
  /// Where her plan takes her with the bodies left out.
  #[serde_as(as = "Vec3asVec")]
  pub planned: Vec3,
  /// Where she will really be: her plan flown among the bodies. The same as
  /// `planned` where her drive holds her course against every pull.
  #[serde_as(as = "Vec3asVec")]
  pub flown: Vec3,
  /// The body she will crash into on the way, if any: `flown` is then the
  /// point of impact.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub impact: Option<String>,
}

/// A ship that met a body's surface.
#[derive(Debug, Clone, PartialEq)]
pub struct Impact {
  pub body: String,
  /// Seconds into the flight.
  pub after: f64,
}

/// How a flight came out.
#[derive(Debug, Clone, PartialEq)]
pub struct Flown {
  pub position: Vec3,
  pub velocity: Vec3,
  /// The body she crashed into, if she did; the flight stops there.
  pub impact: Option<Impact>,
  /// The most thrust, in m/s^2, the flight asked of the drive beyond what it
  /// has: zero where the drive held the course throughout.
  pub shortfall: f64,
  /// The hardest pull, in m/s^2, she flew through.
  pub strongest_pull: f64,
  /// The closest she came to a surface, in metres, and to which body:
  /// `None` where no body was in reach.
  pub closest: Option<(String, f64)>,
}

/// The drive's burn, and what the ship then accelerates at, for a planned
/// acceleration `planned` in a pull of `pull`: she burns the plan less the
/// pull, up to `limit`. `None` for `limit` is a ship that cannot burn.
fn burn(planned: Vec3, pull: Vec3, limit: Option<f64>) -> (Vec3, f64) {
  let Some(limit) = limit else {
    return (pull, 0.0);
  };
  let wanted = planned - pull;
  let asked = wanted.magnitude();
  if asked <= limit {
    // Exactly the plan: the burn cancels the pull.
    (planned, 0.0)
  } else {
    (wanted.normalize_to(limit) + pull, asked - limit)
  }
}

/// Fly a ship from `position` and `velocity` through `legs`, each a planned
/// acceleration in m/s^2 and how many seconds to hold it, among `bodies`.
///
/// `limit` is the thrust her drive has, in m/s^2: she burns against the pull
/// to hold each leg's planned acceleration as far as that allows. `None` is a
/// ship that cannot burn at all, who falls whatever her legs say.
#[must_use]
pub fn fly(bodies: &[Body], position: Vec3, velocity: Vec3, legs: &[(Vec3, f64)], limit: Option<f64>) -> Flown {
  let mut flown = Flown {
    position,
    velocity,
    impact: None,
    shortfall: 0.0,
    strongest_pull: 0.0,
    closest: None,
  };
  let mut time = 0.0;
  for &(planned, duration) in legs {
    let mut left = duration;
    while left > 1e-6 {
      let step = left.min(STEP);
      let pull = field(bodies, flown.position, time);
      let (accel, short) = burn(planned, pull, limit);
      let next = flown.position + flown.velocity * step + accel * step * step / 2.0;
      // The pull changes as she moves, so average it over the step. A ship
      // holding her plan accelerates the same at both ends, and the step is
      // then exact.
      let pull_after = field(bodies, next, time + step);
      let (accel_after, short_after) = burn(planned, pull_after, limit);
      flown.velocity += (accel + accel_after) / 2.0 * step;
      flown.position = next;
      flown.shortfall = flown.shortfall.max(short).max(short_after);
      flown.strongest_pull = flown.strongest_pull.max(pull.magnitude()).max(pull_after.magnitude());
      time += step;
      left -= step;

      for body in bodies {
        let height = (flown.position - body.position_at(time)).magnitude() - body.radius;
        if height > body.reach() {
          continue;
        }
        if flown.closest.as_ref().is_none_or(|(_, closest)| height < *closest) {
          flown.closest = Some((body.name.clone(), height));
        }
        if height <= 0.0 {
          flown.impact = Some(Impact {
            body: body.name.clone(),
            after: time,
          });
          return flown;
        }
      }
    }
  }
  flown
}

#[cfg(test)]
mod tests {
  use super::*;
  use cgmath::assert_relative_eq;

  const TURN: f64 = 360.0;

  /// A body with a 6,000 km radius that pulls at 1 G on its surface.
  fn world() -> Body {
    let radius = 6.0e6;
    Body {
      name: "World".to_string(),
      position: Vec3::zero(),
      velocity: Vec3::zero(),
      mu: G * radius * radius,
      radius,
    }
  }

  #[test]
  fn the_pull_falls_with_the_square_of_the_distance_and_stops_at_the_floor() {
    let world = world();
    let bodies = [world.clone()];
    let at_two_radii = field(&bodies, Vec3::new(2.0 * world.radius, 0.0, 0.0), 0.0);
    assert_relative_eq!(at_two_radii.x, -G / 4.0, max_relative = 1e-9);
    assert_relative_eq!(world.reach(), 10.0 * world.radius, max_relative = 1e-9);
    assert_eq!(field(&bodies, Vec3::new(1.01 * world.reach(), 0.0, 0.0), 0.0), Vec3::zero());
    assert_relative_eq!(world.radius_of_pull(G / 4.0).unwrap(), 2.0 * world.radius, max_relative = 1e-9);
    assert_eq!(world.radius_of_pull(2.0 * G), None);
  }

  #[test]
  fn a_ship_with_thrust_to_spare_flies_her_plan_as_if_the_body_were_not_there() {
    let bodies = [world()];
    let start = Vec3::new(1.5 * 6.0e6, 0.0, 0.0);
    let velocity = Vec3::new(0.0, 1000.0, 0.0);
    let planned = Vec3::new(0.0, 0.0, G);
    let flown = fly(&bodies, start, velocity, &[(planned, TURN)], Some(3.0 * G));
    assert_relative_eq!(
      flown.position,
      start + velocity * TURN + planned * TURN * TURN / 2.0,
      max_relative = 1e-9
    );
    assert_relative_eq!(flown.velocity, velocity + planned * TURN, max_relative = 1e-9);
    assert_relative_eq!(flown.shortfall, 0.0);
    assert!(flown.impact.is_none());
    assert!(flown.strongest_pull > 0.4 * G);
  }

  #[test]
  fn a_ship_holding_station_stays_put_and_one_without_a_drive_falls_and_crashes() {
    let bodies = [world()];
    let start = Vec3::new(6.0e6 + 400_000.0, 0.0, 0.0);
    let held = fly(&bodies, start, Vec3::zero(), &[(Vec3::zero(), TURN)], Some(2.0 * G));
    assert_relative_eq!(held.position, start, max_relative = 1e-12);
    assert!(held.impact.is_none());

    // Without a drive she falls 400 km at nearly 1 G in under a turn.
    let fell = fly(&bodies, start, Vec3::zero(), &[(Vec3::zero(), TURN)], None);
    let impact = fell.impact.expect("she hits the surface");
    assert_eq!(impact.body, "World");
    assert!(impact.after > 280.0 && impact.after < 320.0, "after {}", impact.after);
  }

  #[test]
  fn a_drive_weaker_than_the_pull_gives_all_it_has_and_reports_the_shortfall() {
    let bodies = [world()];
    let start = Vec3::new(6.0e6 + 2.0e6, 0.0, 0.0);
    let pull = field(&bodies, start, 0.0).magnitude();
    let flown = fly(&bodies, start, Vec3::zero(), &[(Vec3::zero(), 60.0)], Some(pull / 2.0));
    assert!(flown.shortfall >= pull / 2.0 * 0.999);
    // She sinks at half the pull, not all of it.
    let sunk = start.x - flown.position.x;
    assert_relative_eq!(sunk, pull / 2.0 * 60.0 * 60.0 / 2.0, max_relative = 0.01);
  }

  #[test]
  fn a_ship_left_to_fall_at_orbital_speed_goes_round() {
    let world = world();
    let bodies = [world.clone()];
    let orbit = 2.0 * world.radius;
    let speed = (world.mu / orbit).sqrt();
    let period = 2.0 * std::f64::consts::PI * orbit / speed;
    let start = Vec3::new(orbit, 0.0, 0.0);
    let flown = fly(&bodies, start, Vec3::new(0.0, speed, 0.0), &[(Vec3::zero(), period)], None);
    assert!(flown.impact.is_none());
    assert_relative_eq!(flown.position, start, epsilon = orbit * 1e-3);
    let (name, height) = flown.closest.unwrap();
    assert_eq!(name, "World");
    assert_relative_eq!(height, world.radius, max_relative = 1e-3);
  }

  #[test]
  fn a_body_out_of_reach_has_no_part_in_a_flight() {
    let world = world();
    let far = Vec3::new(world.reach() + 5.0e6, 0.0, 0.0);
    // 5,000 km beyond reach: 1 km/s for a turn does not get there, 20 km/s does.
    assert!(!within_reach(std::slice::from_ref(&world), far, 1000.0, 0.0, TURN));
    assert!(within_reach(&[world], far, 20_000.0, 0.0, TURN));
  }

  #[test]
  fn the_report_names_the_body_and_what_holding_against_it_costs() {
    let world = world();
    let at = Vec3::new(2.0 * world.radius, 0.0, 0.0);
    let report = GravityReport::at(std::slice::from_ref(&world), at, Some(2.0 * G)).unwrap();
    assert_eq!(report.body, "World");
    assert_relative_eq!(report.height, world.radius, max_relative = 1e-9);
    assert_relative_eq!(report.pull, 0.25, max_relative = 1e-9);
    assert_relative_eq!(report.burn, 0.25, max_relative = 1e-9);
    assert_relative_eq!(report.thrust, 2.0);
    // A drive too weak for the pull gives all it has; a dead one gives none.
    let weak = GravityReport::at(std::slice::from_ref(&world), at, Some(0.1 * G)).unwrap();
    assert_relative_eq!(weak.burn, 0.1, max_relative = 1e-9);
    assert_relative_eq!(GravityReport::at(std::slice::from_ref(&world), at, None).unwrap().burn, 0.0);
    // Out of reach there is nothing to report.
    let far = Vec3::new(1.01 * world.reach(), 0.0, 0.0);
    assert!(GravityReport::at(&[world], far, Some(G)).is_none());
  }

  #[test]
  fn a_moving_body_carries_its_pull_with_it() {
    let mut world = world();
    world.velocity = Vec3::new(0.0, 10_000.0, 0.0);
    let ship = Vec3::new(0.0, 10_000.0 * TURN + 2.0 * world.radius, 0.0);
    let pull = field(&[world], ship, TURN);
    assert_relative_eq!(pull.y, -G / 4.0, max_relative = 1e-9);
  }
}
