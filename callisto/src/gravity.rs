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
use serde::{Deserialize, Serialize};
use serde_with::serde_as;

use crate::computer::{path_pieces, plot_course, FlightPathResult, PathMode};
use crate::entity::{Entity, Vec3, DEFAULT_ACCEL_DURATION, DELTA_TIME_F64, G};
use crate::payloads::Vec3asVec;
use crate::planet::Planet;
use crate::ship::{AccelPair, FlightPlan};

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
  /// Her red line: the height above that body's surface, in metres, below
  /// which its pull is more than her drive and she cannot hold her height.
  /// `None` where her drive is more than its pull even at the surface, or
  /// she cannot burn at all.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub red_line: Option<f64>,
  /// She is on the orbit she was ordered to, falling round the body rather
  /// than holding against it.
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub in_orbit: bool,
}

/// A ship whose plan, flown on, runs her into a body, for her crew to see.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CollisionWarning {
  /// The body she will hit.
  pub body: String,
  /// The turn she hits it in: 1 is the coming turn.
  pub turns: u32,
  /// Nothing she can do will avoid it.
  pub doomed: bool,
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
      red_line: (thrust > 0.0)
        .then(|| body.radius_of_pull(thrust))
        .flatten()
        .map(|radius| radius - body.radius),
      in_orbit: false,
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

/// What a ship's drive does about the pull, as she flies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Drive {
  /// The drive cannot burn: she falls, whatever her plan says.
  Dead,
  /// The flight computer holds her planned course against the pull, with
  /// this much thrust in m/s^2: the usual way to fly.
  Holding(f64),
  /// She burns as planned, up to this much thrust in m/s^2, and the pull
  /// has its way: how a ship in orbit flies, falling round the body.
  FreeFall(f64),
}

/// The drive's burn, and what the ship then accelerates at, for a planned
/// acceleration `planned` in a pull of `pull`, with what she asked of the
/// drive beyond what it has.
fn burn(planned: Vec3, pull: Vec3, drive: Drive) -> (Vec3, f64) {
  match drive {
    Drive::Dead => (pull, 0.0),
    Drive::Holding(limit) => {
      let wanted = planned - pull;
      let asked = wanted.magnitude();
      if asked <= limit {
        // Exactly the plan: the burn cancels the pull.
        (planned, 0.0)
      } else {
        (wanted.normalize_to(limit) + pull, asked - limit)
      }
    }
    Drive::FreeFall(limit) => {
      let asked = planned.magnitude();
      if asked <= limit {
        (planned + pull, 0.0)
      } else {
        (planned.normalize_to(limit) + pull, asked - limit)
      }
    }
  }
}

/// How far through a step, from 0 to 1, a ship moving from `before` to
/// `after` meets `body`'s surface, the step starting `start` seconds into the
/// flight and lasting `step`: found by halving, the step being short.
fn surface_crossing(before: Vec3, after: Vec3, body: &Body, start: f64, step: f64) -> f64 {
  let height = |fraction: f64| {
    let at = before + (after - before) * fraction;
    (at - body.position_at(start + step * fraction)).magnitude() - body.radius
  };
  let (mut outside, mut inside) = (0.0, 1.0);
  for _ in 0..40 {
    let middle = f64::midpoint(outside, inside);
    if height(middle) > 0.0 {
      outside = middle;
    } else {
      inside = middle;
    }
  }
  inside
}

/// Fly a ship from `position` and `velocity` through `legs`, each a planned
/// acceleration in m/s^2 and how many seconds to hold it, among `bodies`.
///
/// `limit` is the thrust her drive has, in m/s^2: she burns against the pull
/// to hold each leg's planned acceleration as far as that allows. `None` is a
/// ship that cannot burn at all, who falls whatever her legs say.
#[must_use]
pub fn fly(bodies: &[Body], position: Vec3, velocity: Vec3, legs: &[(Vec3, f64)], limit: Option<f64>) -> Flown {
  fly_with(bodies, position, velocity, legs, limit.map_or(Drive::Dead, Drive::Holding))
}

/// [`fly`], with the drive doing what `drive` says about the pull.
#[must_use]
pub fn fly_with(bodies: &[Body], position: Vec3, velocity: Vec3, legs: &[(Vec3, f64)], drive: Drive) -> Flown {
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
      let (accel, short) = burn(planned, pull, drive);
      let next = flown.position + flown.velocity * step + accel * step * step / 2.0;
      // The pull changes as she moves, so average it over the step. A ship
      // holding her plan accelerates the same at both ends, and the step is
      // then exact.
      let pull_after = field(bodies, next, time + step);
      let (accel_after, short_after) = burn(planned, pull_after, drive);
      flown.velocity += (accel + accel_after) / 2.0 * step;
      let before = flown.position;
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
          // She went in during the step: put her where she met the surface.
          let fraction = surface_crossing(before, next, body, time - step, step);
          flown.position = before + (next - before) * fraction;
          flown.impact = Some(Impact {
            body: body.name.clone(),
            after: time - step + step * fraction,
          });
          return flown;
        }
      }
    }
  }
  flown
}

/// What gravity did to a plotted course, for the pilot to see.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CourseGravity {
  /// The strongest pull, in G, the course flies through.
  pub strongest_pull: f64,
  /// The thrust, in G, the course was planned with: her drive less what
  /// holding against that pull takes.
  pub planned_thrust: f64,
  /// Her drive's thrust, in G.
  pub thrust: f64,
  /// The body the course runs into, if it does: the path stops there.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub impact: Option<String>,
}

/// A plotted course flown among the bodies.
struct FlownCourse {
  path: Vec<Vec3>,
  end_velocity: Vec3,
  strongest_pull: f64,
  impact: Option<String>,
}

/// The bodies as they will be `time` seconds on.
#[must_use]
pub fn later(bodies: &[Body], time: f64) -> Vec<Body> {
  bodies
    .iter()
    .map(|body| Body {
      position: body.position_at(time),
      ..body.clone()
    })
    .collect()
}

/// Fly `course` among `bodies` on a drive of `thrust` m/s^2, in the same
/// pieces its path is drawn in, stopping at a surface.
fn fly_course(bodies: &[Body], start: Vec3, velocity: Vec3, course: &FlightPathResult, thrust: f64) -> FlownCourse {
  let (a_1, t_1) = (course.plan.0 .0, course.plan.0 .1);
  let (a_2, t_2) = course.plan.1.as_ref().map_or((Vec3::zero(), 0), |second| (second.0, second.1));
  #[allow(clippy::cast_precision_loss)]
  let pieces = path_pieces(&a_1, &a_2, t_1 as f64, t_2 as f64);
  fly_pieces(bodies, start, velocity, &pieces, thrust)
}

/// Fly `pieces`, each an acceleration and how long to hold it, among
/// `bodies` on a drive of `thrust` m/s^2, with a point on the path at the end
/// of each piece, stopping at a surface.
fn fly_pieces(bodies: &[Body], start: Vec3, velocity: Vec3, pieces: &[(Vec3, f64)], thrust: f64) -> FlownCourse {
  let mut flown = FlownCourse {
    path: vec![start],
    end_velocity: velocity,
    strongest_pull: 0.0,
    impact: None,
  };
  let (mut position, mut time) = (start, 0.0);
  for &(accel, step) in pieces {
    let piece = fly(
      &later(bodies, time),
      position,
      flown.end_velocity,
      &[(accel, step)],
      Some(thrust),
    );
    position = piece.position;
    flown.end_velocity = piece.velocity;
    flown.strongest_pull = flown.strongest_pull.max(piece.strongest_pull);
    flown.path.push(position);
    time += step;
    if let Some(impact) = piece.impact {
      flown.impact = Some(impact.body);
      break;
    }
  }
  flown
}

/// How many turns ahead the safeties look before letting a plan be assigned.
pub const ASSIGN_LOOKAHEAD: u32 = 5;

/// How many turns ahead the flight computer looks each turn before taking
/// the helm to avoid a crash.
pub const GUARD_LOOKAHEAD: u32 = 2;

/// How far above a body the computer brings a ship it takes the helm of, as
/// a multiple of the body's radius from its centre.
pub const SAFE_HEIGHT: f64 = 1.1;

/// A standing order to orbit a body: a circle `altitude` metres above its
/// surface. The flight computer flies her onto it, then lets her fall round.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrbitOrder {
  pub body: String,
  pub altitude: f64,
}

/// How near the orbit asked for counts as on it, as a fraction of its radius
/// and of its speed.
const ORBIT_TOLERANCE: f64 = 0.02;

impl OrbitOrder {
  /// The orbit's radius from the body's centre, and the speed that holds it.
  fn circle(&self, body: &Body) -> (f64, f64) {
    let radius = body.radius + self.altitude;
    (radius, (body.mu / radius).sqrt())
  }

  /// Whether a ship at `position` and `velocity` is on the orbit asked for:
  /// at its height, going round at its speed, neither climbing nor falling.
  #[must_use]
  pub fn holds(&self, body: &Body, position: Vec3, velocity: Vec3) -> bool {
    let (radius, speed) = self.circle(body);
    let out = position - body.position;
    let distance = out.magnitude();
    if distance <= 0.0 {
      return false;
    }
    let up = out / distance;
    let relative = velocity - body.velocity;
    let climbing = relative.dot(up);
    let round = (relative - up * climbing).magnitude();
    (distance - radius).abs() <= ORBIT_TOLERANCE * radius
      && climbing.abs() <= ORBIT_TOLERANCE * speed
      && (round - speed).abs() <= ORBIT_TOLERANCE * speed
  }

  /// Where a ship at `position` and `velocity` joins the orbit, and the
  /// velocity she needs there: straight above or below where she is, going
  /// round the way she already goes (or eastward, about the y axis, if she
  /// is not going round at all).
  #[must_use]
  pub fn insertion(&self, body: &Body, position: Vec3, velocity: Vec3) -> (Vec3, Vec3) {
    let (radius, speed) = self.circle(body);
    let out = position - body.position;
    let up = if out.magnitude() > 0.0 {
      out.normalize()
    } else {
      Vec3::unit_x()
    };
    let relative = velocity - body.velocity;
    let along = relative - up * relative.dot(up);
    let round = if along.magnitude() > 1.0 {
      along.normalize()
    } else {
      let east = Vec3::unit_y().cross(up);
      if east.magnitude() > 1e-6 {
        east.normalize()
      } else {
        Vec3::unit_z()
      }
    };
    (body.position + up * radius, body.velocity + round * speed)
  }

  /// The course that puts a ship with `thrust` m/s^2 of drive onto the orbit,
  /// planned among `bodies`; or no burn at all if she is on it already.
  #[must_use]
  pub fn course(&self, bodies: &[Body], position: Vec3, velocity: Vec3, thrust: f64) -> Option<FlightPathResult> {
    let body = bodies.iter().find(|body| body.name == self.body)?;
    if self.holds(body, position, velocity) {
      return None;
    }
    let (point, joining) = self.insertion(body, position, velocity);
    Some(plot_course_among(bodies, position, velocity, thrust, point, joining, Some(body.velocity), None).0)
  }
}

/// What the flight computer does when it takes the helm to avoid a crash.
#[derive(Debug, Clone, PartialEq)]
pub enum Avoidance {
  /// Come to a stop relative to the body, where she is or at a safe height.
  Stop(FlightPlan),
  /// Burn as hard as she can straight away from the body.
  Flee(FlightPlan),
  /// Burn as hard as she can straight away, though even that will not save her.
  Doomed(FlightPlan),
}

impl Avoidance {
  #[must_use]
  pub fn plan(&self) -> &FlightPlan {
    match self {
      Avoidance::Stop(plan) | Avoidance::Flee(plan) | Avoidance::Doomed(plan) => plan,
    }
  }
}

/// How a ship at `position` and `velocity` with `thrust` m/s^2 of drive
/// avoids hitting `body`, among `bodies` as the turn starts: a stop above it
/// if that is safe, otherwise everything she has straight away from it.
#[must_use]
pub fn avoid(bodies: &[Body], body: &Body, position: Vec3, velocity: Vec3, thrust: f64) -> Avoidance {
  let out = position - body.position;
  let away = if out.magnitude() > 0.0 {
    out.normalize()
  } else {
    Vec3::unit_x()
  };
  let height = out.magnitude().max(body.radius * SAFE_HEIGHT);
  let (stop, gravity) = plot_course_among(
    bodies,
    position,
    velocity,
    thrust,
    body.position + away * height,
    body.velocity,
    Some(body.velocity),
    None,
  );
  if gravity.as_ref().is_none_or(|gravity| gravity.impact.is_none()) {
    return Avoidance::Stop(stop.plan);
  }
  let (flee, gravity) = held_burn(bodies, position, velocity, away * thrust, thrust);
  if gravity.is_some_and(|gravity| gravity.impact.is_some()) {
    Avoidance::Doomed(flee.plan)
  } else {
    Avoidance::Flee(flee.plan)
  }
}

/// How many turns ahead a held burn is drawn.
pub const HELD_BURN_TURNS: u32 = 5;

/// A burn of `accel` m/s^2 held from now on, for a ship with `thrust` m/s^2
/// of drive among `bodies`: the plan, and the route it flies over the next
/// [`HELD_BURN_TURNS`] turns, stopping at a surface. As with a plotted
/// course, gravity's part is reported only where a body pulls on the way.
#[must_use]
pub fn held_burn(
  bodies: &[Body], start_pos: Vec3, start_vel: Vec3, accel: Vec3, thrust: f64,
) -> (FlightPathResult, Option<CourseGravity>) {
  let pieces: Vec<(Vec3, f64)> = (0..HELD_BURN_TURNS).map(|_| (accel, DELTA_TIME_F64)).collect();
  let flown = fly_pieces(bodies, start_pos, start_vel, &pieces, thrust);
  let gravity = (flown.strongest_pull >= FIELD_FLOOR || flown.impact.is_some()).then(|| CourseGravity {
    strongest_pull: flown.strongest_pull / G,
    planned_thrust: accel.magnitude() / G,
    thrust: thrust / G,
    impact: flown.impact.clone(),
  });
  let course = FlightPathResult {
    path: flown.path,
    end_velocity: flown.end_velocity,
    plan: FlightPlan::new(AccelPair(accel, DEFAULT_ACCEL_DURATION), None),
    mode: PathMode::default(),
  };
  (course, gravity)
}

/// Plot a course among `bodies` for a ship with `thrust` m/s^2 of drive.
///
/// Out of reach of every body this is [`plot_course`] unchanged. Near one,
/// the course is planned with what her drive has left once it holds her
/// against the strongest pull on the way, then flown among the bodies as the
/// turn will fly it: if that meets a stronger pull than was allowed for, it
/// is planned again with less. The path is the course as flown, and stops at
/// a surface if it meets one.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn plot_course_among(
  bodies: &[Body], start_pos: Vec3, start_vel: Vec3, thrust: f64, end_pos: Vec3, end_vel: Vec3,
  target_vel: Option<Vec3>, target_accel: Option<Vec3>,
) -> (FlightPathResult, Option<CourseGravity>) {
  let plot = |budget| plot_course(start_pos, start_vel, budget, end_pos, end_vel, target_vel, target_accel);
  let mut budget = thrust;
  let mut course = plot(budget);
  #[allow(clippy::cast_precision_loss)]
  let duration = course.plan.iter().map(|leg| leg.1 as f64).sum::<f64>();
  if !within_reach(bodies, start_pos, start_vel.magnitude(), thrust, duration.max(DELTA_TIME_F64)) {
    return (course, None);
  }
  let mut flown = fly_course(bodies, start_pos, start_vel, &course, thrust);
  // A drive that cannot hold her still plans something: the flown path then
  // shows her falling.
  let least = (thrust * 0.01).max(1e-3);
  for _ in 0..4 {
    let left = (thrust - flown.strongest_pull).max(least);
    if left >= budget - 1e-9 {
      break;
    }
    budget = left;
    course = plot(budget);
    flown = fly_course(bodies, start_pos, start_vel, &course, thrust);
  }
  if flown.strongest_pull < FIELD_FLOOR && flown.impact.is_none() {
    return (course, None);
  }
  course.path = flown.path;
  course.end_velocity = flown.end_velocity;
  let gravity = CourseGravity {
    strongest_pull: flown.strongest_pull / G,
    planned_thrust: budget / G,
    thrust: thrust / G,
    impact: flown.impact,
  };
  (course, Some(gravity))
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
    // A 2 G drive is more than the world's 1 G even at the surface.
    assert_eq!(report.red_line, None);
    // A drive too weak for the pull gives all it has; a dead one gives none.
    let weak = GravityReport::at(std::slice::from_ref(&world), at, Some(0.1 * G)).unwrap();
    assert_relative_eq!(weak.burn, 0.1, max_relative = 1e-9);
    // A 0.1 G drive cannot hold her within 19,000 km of the surface: the
    // pull is 0.1 G at sqrt(10) radii from the centre.
    assert_relative_eq!(
      weak.red_line.unwrap(),
      (10.0_f64.sqrt() - 1.0) * world.radius,
      max_relative = 1e-9
    );
    assert_relative_eq!(GravityReport::at(std::slice::from_ref(&world), at, None).unwrap().burn, 0.0);
    // Out of reach there is nothing to report.
    let far = Vec3::new(1.01 * world.reach(), 0.0, 0.0);
    assert!(GravityReport::at(&[world], far, Some(G)).is_none());
  }

  #[test]
  fn a_course_far_from_every_body_is_plotted_as_before() {
    let far = Vec3::new(1.0e9, 0.0, 0.0);
    let end = far + Vec3::new(5.0e6, 2.0e6, 0.0);
    let plain = plot_course(far, Vec3::zero(), 2.0 * G, end, Vec3::zero(), None, None);
    let (course, gravity) = plot_course_among(&[world()], far, Vec3::zero(), 2.0 * G, end, Vec3::zero(), None, None);
    assert_eq!(course, plain);
    assert!(gravity.is_none());
  }

  #[test]
  fn a_course_near_a_world_is_planned_with_the_thrust_left_and_flown_to_its_end() {
    let world = world();
    let start = Vec3::new(1.5 * world.radius, 0.0, 0.0);
    let end = start + Vec3::new(0.0, 3.0e6, 0.0);
    let thrust = 2.0 * G;
    let (course, gravity) = plot_course_among(
      std::slice::from_ref(&world),
      start,
      Vec3::zero(),
      thrust,
      end,
      Vec3::zero(),
      None,
      None,
    );
    let gravity = gravity.expect("the world pulls on the course");
    assert!(gravity.strongest_pull > 0.4, "{gravity:?}");
    assert!(gravity.planned_thrust <= 2.0 - gravity.strongest_pull + 1e-6, "{gravity:?}");
    assert!(gravity.impact.is_none());
    // Every burn is within what the drive has left, so she flies it as planned.
    for leg in course.plan.iter() {
      assert!(leg.0.magnitude() <= gravity.planned_thrust * G + 1e-6, "{leg:?}");
    }
    // And she ends where the same plan ends in empty space: the drive takes
    // the pull out entirely. (Neither is exactly at `end`, as the plan's
    // burns are in whole seconds.)
    #[allow(clippy::cast_precision_loss)]
    let legs: Vec<(Vec3, f64)> = course.plan.iter().map(|leg| (leg.0, leg.1 as f64)).collect();
    let in_empty_space = fly(&[], start, Vec3::zero(), &legs, Some(thrust)).position;
    let arrived = *course.path.last().unwrap();
    assert!(
      (arrived - in_empty_space).magnitude() < 1.0,
      "{:.1} m apart",
      (arrived - in_empty_space).magnitude()
    );
    assert!(
      (arrived - end).magnitude() < 20_000.0,
      "she ends {:.0} m off",
      (arrived - end).magnitude()
    );
  }

  #[test]
  fn a_course_into_a_world_stops_at_its_surface() {
    let world = world();
    let start = Vec3::new(1.2 * world.radius, 0.0, 0.0);
    let (course, gravity) = plot_course_among(
      std::slice::from_ref(&world),
      start,
      Vec3::zero(),
      3.0 * G,
      Vec3::zero(),
      Vec3::zero(),
      None,
      None,
    );
    assert_eq!(gravity.unwrap().impact.as_deref(), Some("World"));
    let last = course.path.last().unwrap().magnitude();
    assert_relative_eq!(last, world.radius, max_relative = 1e-3);
  }

  #[test]
  fn a_held_burn_is_drawn_for_turns_ahead_and_stops_at_a_surface() {
    let world = world();
    // Far out, a held burn is plain kinematics, five turns of it.
    let far = Vec3::new(1.0e9, 0.0, 0.0);
    let accel = Vec3::new(0.0, G, 0.0);
    let (course, gravity) = held_burn(std::slice::from_ref(&world), far, Vec3::zero(), accel, 2.0 * G);
    assert!(gravity.is_none());
    assert_eq!(course.path.len(), 1 + HELD_BURN_TURNS as usize);
    let time = f64::from(HELD_BURN_TURNS) * TURN;
    assert_relative_eq!(
      *course.path.last().unwrap(),
      far + accel * time * time / 2.0,
      max_relative = 1e-9
    );
    assert_eq!(course.plan.0 .0, accel);

    // Burning straight at the world from close in ends on its surface.
    let near = Vec3::new(1.2 * world.radius, 0.0, 0.0);
    let (course, gravity) = held_burn(
      std::slice::from_ref(&world),
      near,
      Vec3::zero(),
      Vec3::new(-G, 0.0, 0.0),
      2.0 * G,
    );
    assert_eq!(gravity.unwrap().impact.as_deref(), Some("World"));
    assert!(course.path.len() <= 1 + HELD_BURN_TURNS as usize);
    assert_relative_eq!(course.path.last().unwrap().magnitude(), world.radius, max_relative = 1e-6);
  }

  #[test]
  fn avoiding_a_world_stops_above_it_when_there_is_time_and_flees_when_not() {
    let world = world();
    let bodies = [world.clone()];
    // 2,000 km up, falling at 1 km/s, with 3 G: room to stop.
    let up = Vec3::new(world.radius + 2.0e6, 0.0, 0.0);
    let falling = Vec3::new(-1000.0, 0.0, 0.0);
    let Avoidance::Stop(plan) = avoid(&bodies, &world, up, falling, 3.0 * G) else {
      panic!("she has room to stop")
    };
    #[allow(clippy::cast_precision_loss)]
    let legs: Vec<(Vec3, f64)> = plan.iter().map(|leg| (leg.0, leg.1 as f64)).collect();
    assert!(fly(&bodies, up, falling, &legs, Some(3.0 * G)).impact.is_none());

    // 100 km up, diving at 5 km/s, with 1 G: no way out.
    let low = Vec3::new(world.radius + 100_000.0, 0.0, 0.0);
    let diving = Vec3::new(-5000.0, 0.0, 0.0);
    let Avoidance::Doomed(plan) = avoid(&bodies, &world, low, diving, G) else {
      panic!("nothing saves her")
    };
    // Even so, she burns everything straight away from it.
    assert_relative_eq!(plan.0 .0, Vec3::new(G, 0.0, 0.0), epsilon = 1e-9);
  }

  #[test]
  fn a_ship_on_her_orbit_falls_round_it_and_one_off_it_is_flown_on() {
    let world = world();
    let bodies = [world.clone()];
    let order = OrbitOrder {
      body: "World".to_string(),
      altitude: 1.0e6,
    };
    let radius = world.radius + 1.0e6;
    let speed = (world.mu / radius).sqrt();
    let on = Vec3::new(radius, 0.0, 0.0);
    let going_round = Vec3::new(0.0, 0.0, speed);
    assert!(order.holds(&world, on, going_round));
    assert!(order.course(&bodies, on, going_round, 3.0 * G).is_none());
    // Falling free for a turn keeps her on it.
    let fell = fly_with(&bodies, on, going_round, &[(Vec3::zero(), TURN)], Drive::FreeFall(3.0 * G));
    assert!(order.holds(&world, fell.position, fell.velocity));
    // Holding station instead does not: she is no longer going round.
    let held = fly(&bodies, on, going_round, &[(Vec3::zero(), TURN)], Some(3.0 * G));
    assert!(!order.holds(&world, held.position, held.velocity));

    // From 4,000 km higher and at rest, the course ends on the orbit at its speed.
    let above = Vec3::new(radius + 4.0e6, 0.0, 0.0);
    let (point, joining) = order.insertion(&world, above, Vec3::zero());
    assert_relative_eq!(point, on, epsilon = 1e-6);
    assert_relative_eq!(joining.magnitude(), speed, max_relative = 1e-9);
    let course = order
      .course(&bodies, above, Vec3::zero(), 3.0 * G)
      .expect("she has to be flown on");
    assert!((*course.path.last().unwrap() - on).magnitude() < 20_000.0);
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
