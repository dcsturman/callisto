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
//! **Grav-comp off.** A plan can also leave the pull to act: the drive idle,
//! or burning as planned and no more. That is how a ship takes up and keeps
//! an orbit (see [`OrbitOrder`]), and it costs her drive nothing.
//!
//! **Impact.** A ship whose path meets a body's surface has crashed.
//!
//! Far from every body the pull is ignored ([`FIELD_FLOOR`]), so a fight in
//! deep space is flown exactly as it was before gravity. Where any body does
//! reach her, every body pulls on her, however far off: near a world that
//! goes round a sun she feels the sun as the world does, and the two fall
//! round it together (see [`field`]).

use cgmath::{InnerSpace, Zero};
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use ts_rs::TS;

use crate::computer::{path_pieces, plot_course, FlightPathResult, PathMode};
use crate::entity::{Entity, Vec3, DEFAULT_ACCEL_DURATION, DELTA_TIME_F64, G};
use crate::limits::{MAX_ALL_AVOID_WORK, MAX_AVOID_WORK, MAX_COURSE_WORK, MAX_ORBIT_WORK};
use crate::payloads::Vec3asVec;
use crate::planet::Planet;
use crate::ship::{AccelPair, FlightPlan, Operation};

/// The Gravitational Constant, in m^3 / (kg s^2). Not to be confused with
/// [`G`], the acceleration of one standard gravity.
pub const G_CONST: f64 = 6.673e-11;

/// A pull weaker than this, in m/s^2, is ignored: 0.01 G moves a ship 6 km
/// in a turn, which is nothing at the ranges ships fight at.
pub const FIELD_FLOOR: f64 = 0.01 * G;

/// The longest step, in seconds, a ship is flown in while a body pulls on her.
const STEP: f64 = 10.0;

/// A body that pulls: where it is as a flight starts and how it moves.
///
/// A planet goes round its primary, so its path curves: `accel` is the
/// acceleration that bends it, taken as steady over the flight.
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
  pub name: String,
  /// Where the body is as the flight starts.
  pub position: Vec3,
  /// How the body moves as the flight starts.
  pub velocity: Vec3,
  /// How the body's velocity changes, in m/s^2, as it goes round its
  /// primary (see [`Planet::acceleration`]). Zero for a body that goes
  /// round nothing.
  pub accel: Vec3,
  /// The Gravitational Constant times the body's mass, in m^3/s^2.
  pub mu: f64,
  pub radius: f64,
}

impl Body {
  /// The body a planet is as a turn starts, from the planet as that turn
  /// ends `turn` seconds later (planets are moved before ships are).
  ///
  /// # Arguments
  /// * `planet` - The planet.
  /// * `find` - Looks up a planet of the same world by name, for its primary.
  /// * `turn` - How long ago the turn started, in seconds: nought for the planet as it is now.
  ///
  /// # Returns
  /// The body.
  #[must_use]
  pub fn at_turn_start<'a>(planet: &Planet, find: &impl Fn(&str) -> Option<&'a Planet>, turn: f64) -> Self {
    let accel = planet.acceleration(find);
    Body {
      name: planet.get_name().to_string(),
      position: planet.get_position() - planet.get_velocity() * turn + accel * turn * turn / 2.0,
      velocity: planet.get_velocity() - accel * turn,
      accel,
      mu: G_CONST * planet.mass,
      radius: planet.radius,
    }
  }

  /// Where the body is `time` seconds into the flight.
  #[must_use]
  pub fn position_at(&self, time: f64) -> Vec3 {
    self.position + self.velocity * time + self.accel * time * time / 2.0
  }

  /// How the body moves `time` seconds into the flight.
  #[must_use]
  pub fn velocity_at(&self, time: f64) -> Vec3 {
    self.velocity + self.accel * time
  }

  /// How the body's path bends, for a course plotted to meet it: `None` for
  /// a body that moves in a straight line.
  #[must_use]
  pub fn bending(&self) -> Option<Vec3> {
    (self.accel.magnitude2() > 0.0).then_some(self.accel)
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
/// flight: nothing where no body is within its [`Body::reach`] of her, and
/// otherwise the pull of every body, near or far.
///
/// The far ones matter beside a body that goes round another. A sun's pull
/// on a ship near one of its worlds is slight, but it is what bends the
/// world's own path: feeling it too, she falls round the sun with the world,
/// and an orbit round the world keeps its shape.
#[must_use]
pub fn field(bodies: &[Body], at: Vec3, time: f64) -> Vec3 {
  pull_of(bodies.iter().map(|body| (body, body.reach())), at, time)
}

/// [`field`], for bodies whose reach is already worked out.
///
/// # Arguments
/// * `bodies` - Each body with its [`Body::reach`], in metres.
/// * `at` - Where the ship is.
/// * `time` - Seconds into the flight.
///
/// # Returns
/// The pull, in m/s^2.
fn pull_of<'a>(bodies: impl Iterator<Item = (&'a Body, f64)>, at: Vec3, time: f64) -> Vec3 {
  let (reached, total) = bodies.fold((false, Vec3::zero()), |(reached, total), (body, reach)| {
    let to_body = body.position_at(time) - at;
    let distance = to_body.magnitude().max(body.radius);
    (
      reached || distance <= reach,
      total + to_body.normalize_to(body.mu / (distance * distance)),
    )
  });
  if reached {
    total
  } else {
    Vec3::zero()
  }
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
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(optional_fields)]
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
  /// The path she is falling along, when her drive is leaving the pull to
  /// act rather than holding against it: a ship in orbit, or on her way to
  /// one.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub falling: Option<FallPath>,
}

/// The path a ship falls along round a body, drive idle: how near its
/// surface she comes and how far from it she goes, in metres.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(optional_fields)]
pub struct FallPath {
  /// Her height above the surface at the lowest point: below zero where the
  /// path meets the ground.
  pub low: f64,
  /// Her height above the surface at the highest point: `None` where the
  /// body does not hold her and she falls on past it.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub high: Option<f64>,
}

impl FallPath {
  /// The path a ship at `position` and `velocity` falls along round `body`,
  /// taking its pull alone.
  #[must_use]
  pub fn round(body: &Body, position: Vec3, velocity: Vec3) -> Self {
    let out = position - body.position;
    let moving = velocity - body.velocity;
    let energy = moving.magnitude2() / 2.0 - body.mu / out.magnitude().max(1.0);
    let swing = out.cross(moving).magnitude2();
    // How far from a circle the path is: under one for a closed path.
    let stretch = (1.0 + 2.0 * energy * swing / (body.mu * body.mu)).max(0.0).sqrt();
    let width = swing / body.mu;
    FallPath {
      low: width / (1.0 + stretch) - body.radius,
      high: (stretch < 1.0).then_some(width / (1.0 - stretch) - body.radius),
    }
  }
}

/// A ship whose plan, flown on, runs her into a body, for her crew to see.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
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
      falling: None,
    })
  }
}

/// Where a ship will be at the end of next turn if she flies her plan, for
/// drawing: each point is relative to where she is now, in metres. Worked out
/// by flying the turn on a copy of her, so it is what the turn will do.
#[serde_as]
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(optional_fields)]
pub struct NextTurn {
  /// Where she would be coasting, her drive and the bodies left out.
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  pub coast: Vec3,
  /// Where her plan takes her with the bodies left out.
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  pub planned: Vec3,
  /// Where she will really be: her plan flown among the bodies. The same as
  /// `planned` where her drive holds her course against every pull.
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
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
  /// Grav-comp on: the flight computer holds her planned course against the
  /// pull, with this much thrust in m/s^2. The usual way to fly.
  GravCompOn(f64),
  /// Grav-comp off: she burns as planned, up to this much thrust in m/s^2,
  /// and the pull has its way. How a ship in orbit flies, falling round the
  /// body.
  GravCompOff(f64),
}

/// The drive's burn, and what the ship then accelerates at, for a planned
/// acceleration `planned` in a pull of `pull`, with what she asked of the
/// drive beyond what it has.
fn burn(planned: Vec3, pull: Vec3, drive: Drive) -> (Vec3, f64) {
  match drive {
    Drive::Dead => (pull, 0.0),
    Drive::GravCompOn(limit) => {
      let wanted = planned - pull;
      let asked = wanted.magnitude();
      if asked <= limit {
        // Exactly the plan: the burn cancels the pull.
        (planned, 0.0)
      } else {
        (wanted.normalize_to(limit) + pull, asked - limit)
      }
    }
    Drive::GravCompOff(limit) => {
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

/// One step of a flight.
struct Stepped {
  position: Vec3,
  velocity: Vec3,
  shortfall: f64,
  strongest_pull: f64,
  /// The pull where she ends the step, which is where the next one starts.
  pull_after: Vec3,
}

/// Move a ship at `position` and `velocity`, `time` seconds into a flight
/// among `bodies`, on by `step` seconds with a planned acceleration of
/// `planned` and her drive doing what `drive` says about the pull.
///
/// # Arguments
/// * `bodies` - Each body with its [`Body::reach`], in metres.
/// * `position` - Where she starts the step.
/// * `velocity` - How she moves as it starts, in m/s.
/// * `pull` - The pull on her as it starts, in m/s^2: the last step's
///   `pull_after`, or [`field`] for the first.
/// * `time` - How far into the flight it starts, in seconds.
/// * `planned` - The acceleration she plans, in m/s^2.
/// * `drive` - What her drive does about the pull.
/// * `step` - How long it lasts, in seconds.
///
/// # Returns
/// Where the step leaves her.
#[allow(clippy::too_many_arguments)]
fn advance(
  bodies: &[(&Body, f64)], position: Vec3, velocity: Vec3, pull: Vec3, time: f64, planned: Vec3, drive: Drive,
  step: f64,
) -> Stepped {
  let (accel, short) = burn(planned, pull, drive);
  let next = position + velocity * step + accel * step * step / 2.0;
  // The pull changes as she moves, so average it over the step. A ship
  // holding her plan accelerates the same at both ends, and the step is
  // then exact.
  let pull_after = pull_of(bodies.iter().copied(), next, time + step);
  let (accel_after, short_after) = burn(planned, pull_after, drive);
  Stepped {
    position: next,
    velocity: velocity + (accel + accel_after) / 2.0 * step,
    shortfall: short.max(short_after),
    strongest_pull: pull.magnitude().max(pull_after.magnitude()),
    pull_after,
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
  fly_with(bodies, position, velocity, legs, limit.map_or(Drive::Dead, Drive::GravCompOn))
}

/// One leg of a turn's flying: an acceleration in m/s^2, how long it is
/// held, and whether grav-comp is off for it, so the pull is left to act.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Leg {
  pub acceleration: Vec3,
  pub seconds: f64,
  pub grav_comp_off: bool,
}

/// Fly a ship from `position` and `velocity` through `legs` among `bodies`,
/// each leg with grav-comp on or off as it says. `limit` is
/// the thrust her drive has, in m/s^2; `None` is a ship that cannot burn at
/// all, who falls whatever her legs say.
#[must_use]
pub fn fly_legs(bodies: &[Body], position: Vec3, velocity: Vec3, legs: &[Leg], limit: Option<f64>) -> Flown {
  let legs: Vec<(Vec3, f64, Drive)> = legs
    .iter()
    .map(|leg| {
      let drive = match limit {
        None => Drive::Dead,
        Some(limit) if leg.grav_comp_off => Drive::GravCompOff(limit),
        Some(limit) => Drive::GravCompOn(limit),
      };
      (leg.acceleration, leg.seconds, drive)
    })
    .collect();
  fly_each(bodies, position, velocity, &legs)
}

/// [`fly`], with the drive doing what `drive` says about the pull.
#[must_use]
pub fn fly_with(bodies: &[Body], position: Vec3, velocity: Vec3, legs: &[(Vec3, f64)], drive: Drive) -> Flown {
  let legs: Vec<(Vec3, f64, Drive)> = legs.iter().map(|&(planned, duration)| (planned, duration, drive)).collect();
  fly_each(bodies, position, velocity, &legs)
}

/// Fly a ship through `legs`, each with what her drive does about the pull.
fn fly_each(bodies: &[Body], position: Vec3, velocity: Vec3, legs: &[(Vec3, f64, Drive)]) -> Flown {
  let mut flown = Flown {
    position,
    velocity,
    impact: None,
    shortfall: 0.0,
    strongest_pull: 0.0,
    closest: None,
  };
  let mut closest: Option<(&Body, f64)> = None;
  let named = |closest: Option<(&Body, f64)>| closest.map(|(body, height)| (body.name.clone(), height));
  let reached: Vec<(&Body, f64)> = bodies.iter().map(|body| (body, body.reach())).collect();
  let mut pull = field(bodies, position, 0.0);
  let mut time = 0.0;
  for &(planned, duration, drive) in legs {
    let mut left = duration;
    while left > 1e-6 {
      let step = left.min(STEP);
      let before = flown.position;
      let stepped = advance(&reached, flown.position, flown.velocity, pull, time, planned, drive, step);
      pull = stepped.pull_after;
      let next = stepped.position;
      flown.position = stepped.position;
      flown.velocity = stepped.velocity;
      flown.shortfall = flown.shortfall.max(stepped.shortfall);
      flown.strongest_pull = flown.strongest_pull.max(stepped.strongest_pull);
      time += step;
      left -= step;

      for &(body, reach) in &reached {
        let height = (flown.position - body.position_at(time)).magnitude() - body.radius;
        if height > reach {
          continue;
        }
        if closest.is_none_or(|(_, least)| height < least) {
          closest = Some((body, height));
        }
        if height <= 0.0 {
          // She went in during the step: put her where she met the surface.
          let fraction = surface_crossing(before, next, body, time - step, step);
          flown.position = before + (next - before) * fraction;
          flown.impact = Some(Impact {
            body: body.name.clone(),
            after: time - step + step * fraction,
          });
          flown.closest = named(closest);
          return flown;
        }
      }
    }
  }
  flown.closest = named(closest);
  flown
}

/// What gravity did to a plotted course, for the pilot to see.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(optional_fields)]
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

/// What finding a course in empty space costs, in steps of flight, before
/// anything for the length of its path.
const PLOT_WORK: u64 = 4_000;

/// How much more working out a course may take, counted in steps of flight of
/// up to [`STEP`] seconds, each costing one for the ship and one for every
/// body. Counting steps rather than timing them gives the same answer on every
/// machine.
#[derive(Debug)]
pub(crate) struct Work {
  left: u64,
  spent: bool,
}

impl Work {
  /// The work one course may take: [`MAX_COURSE_WORK`].
  ///
  /// # Returns
  /// The whole allowance, with nothing used.
  pub(crate) fn for_one_course() -> Self {
    Work {
      left: MAX_COURSE_WORK,
      spent: false,
    }
  }

  /// The work finding a way onto an orbit may take: [`MAX_ORBIT_WORK`].
  ///
  /// # Returns
  /// The whole allowance, with nothing used.
  fn for_an_orbit() -> Self {
    Work {
      left: MAX_ORBIT_WORK,
      spent: false,
    }
  }

  /// The work finding ways for every ship to avoid the bodies may take between
  /// them: [`MAX_ALL_AVOID_WORK`].
  ///
  /// # Returns
  /// The whole allowance, with nothing used.
  pub(crate) fn for_every_ship_avoiding() -> Self {
    Work {
      left: MAX_ALL_AVOID_WORK,
      spent: false,
    }
  }

  /// Use up some of the work, if there is enough left.
  ///
  /// # Arguments
  /// * `needed` - How much to use.
  ///
  /// # Returns
  /// `false` if there isn't enough left. No more is allowed after that.
  fn take(&mut self, needed: u64) -> bool {
    if self.spent || needed > self.left {
      self.spent = true;
    } else {
      self.left -= needed;
    }
    !self.spent
  }

  /// Use up what flying past `bodies` for a while takes, as [`Work::take`]
  /// does.
  ///
  /// # Arguments
  /// * `seconds` - How long the flight is.
  /// * `bodies` - The bodies whose pull is worked out at every step.
  ///
  /// # Returns
  /// `false` if there isn't enough left.
  fn take_flight(&mut self, seconds: f64, bodies: &[Body]) -> bool {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let steps = (seconds / STEP).ceil() as u64;
    let for_each = u64::try_from(bodies.len()).unwrap_or(u64::MAX).saturating_add(1);
    self.take(steps.saturating_mul(for_each))
  }

  /// Use up what plotting `course` in empty space took, as [`Work::take`]
  /// does.
  ///
  /// # Arguments
  /// * `course` - The course, with the path drawn for it.
  ///
  /// # Returns
  /// `false` if there isn't enough left.
  fn take_plot(&mut self, course: &FlightPathResult) -> bool {
    let points = u64::try_from(course.path.len()).unwrap_or(u64::MAX);
    self.take(points.saturating_mul(2).saturating_add(PLOT_WORK))
  }

  /// Whether more was asked for than there was, so the course worked out is
  /// not to be relied on.
  ///
  /// # Returns
  /// `true` once [`Work::take`] has refused.
  pub(crate) fn spent(&self) -> bool {
    self.spent
  }
}

/// The bodies as they will be `time` seconds on.
#[must_use]
pub fn later(bodies: &[Body], time: f64) -> Vec<Body> {
  bodies
    .iter()
    .map(|body| Body {
      position: body.position_at(time),
      velocity: body.velocity_at(time),
      ..body.clone()
    })
    .collect()
}

/// Fly `course` among `bodies` on a drive of `thrust` m/s^2, in the same
/// pieces its path is drawn in, stopping at a surface or when `work` runs out.
fn fly_course(
  bodies: &[Body], start: Vec3, velocity: Vec3, course: &FlightPathResult, thrust: f64, work: &mut Work,
) -> FlownCourse {
  let AccelPair(a_1, t_1) = course.plan.first();
  let AccelPair(a_2, t_2) = course.plan.second().unwrap_or(AccelPair(Vec3::zero(), 0));
  #[allow(clippy::cast_precision_loss)]
  let pieces = path_pieces(&a_1, &a_2, t_1 as f64, t_2 as f64);
  fly_pieces(bodies, start, velocity, &pieces, thrust, work)
}

/// Fly `pieces`, each an acceleration and how long to hold it, among
/// `bodies` on a drive of `thrust` m/s^2, with a point on the path at the end
/// of each piece, stopping at a surface or when `work` runs out.
fn fly_pieces(
  bodies: &[Body], start: Vec3, velocity: Vec3, pieces: &[(Vec3, f64)], thrust: f64, work: &mut Work,
) -> FlownCourse {
  let mut flown = FlownCourse {
    path: vec![start],
    end_velocity: velocity,
    strongest_pull: 0.0,
    impact: None,
  };
  let (mut position, mut time) = (start, 0.0);
  for &(accel, step) in pieces {
    if !work.take_flight(step, bodies) {
      break;
    }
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

/// An orbit asked for: a circle `altitude` metres above a body's surface.
#[derive(Debug, Clone, PartialEq)]
pub struct OrbitOrder {
  pub body: String,
  pub altitude: f64,
}

/// How near the orbit asked for counts as on it, as a fraction of its radius
/// and of its speed.
const ORBIT_TOLERANCE: f64 = 0.02;

/// How near the orbit's radius the far end of a fall must come, as a fraction
/// of that radius, for the fall to be left alone: tighter than
/// [`ORBIT_TOLERANCE`], so the burn at the end leaves her well inside it.
const APSIS_TOLERANCE: f64 = 0.005;

/// A ship too weak to fly straight onto her orbit is flown to a gate above
/// it and falls from there: the gate is where the pull is this much of her
/// drive, so most of her thrust is left to get her there.
const GATE_PULL: f64 = 0.25;

/// Falling onto the orbit is taken over flying onto it unless it would take
/// this many times as long: it asks less of the drive and corrects itself.
const FALL_PREFERENCE: f64 = 1.2;

/// The longest fall the computer will look down, in seconds.
const LONGEST_FALL: f64 = 2000.0 * DELTA_TIME_F64;

/// What the orbit computer would have a ship do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrbitPhase {
  /// Fly under power to where she can join the orbit, or fall onto it.
  FlyingIn,
  /// Burn to put the far end of her fall on the orbit.
  Aiming,
  /// Fall toward the orbit with the drive idle.
  Falling,
  /// Burn to make her path the circle asked for.
  Circularising,
  /// Nothing: she is on the orbit, falling round the body.
  OnOrbit,
}

/// What the orbit computer would have a ship do next, from where she is.
#[derive(Debug, Clone, PartialEq)]
pub struct OrbitStep {
  /// What she does: a whole course under power when she is flying in, and
  /// otherwise her next burn, after a fall if it is not yet due. Nothing
  /// where she only falls.
  pub operations: Vec<Operation>,
  pub phase: OrbitPhase,
  /// About how long until she is on the orbit, in seconds, where known.
  pub time_left: Option<f64>,
  /// How long she simply falls before her next burn is due, in seconds:
  /// nothing need be worked out again before then.
  pub quiet_for: f64,
}

/// The whole of a ship's way onto an orbit, worked out by flying it: the
/// plan that takes her there, and the route it flies, a point a turn.
#[derive(Debug, Clone, PartialEq)]
pub struct OrbitRoute {
  /// Every burn and fall, in order, ending in a fall with no end once she
  /// is on the orbit.
  pub plan: FlightPlan,
  pub path: Vec<Vec3>,
  pub end_velocity: Vec3,
  /// When she is on the orbit, in seconds from now: `None` if the plan does
  /// not get her there in the time looked ahead.
  pub on_orbit_after: Option<f64>,
  /// The body she flies into on the way, if she does.
  pub impact: Option<String>,
}

/// How many turns ahead a way onto an orbit is worked out.
pub const ROUTE_TURNS: usize = 1000;

impl Leg {
  /// The leg an operation is flown as: `None` for one that takes no time,
  /// or has no end.
  #[must_use]
  pub fn of(operation: &Operation) -> Option<Self> {
    #[allow(clippy::cast_precision_loss)]
    let seconds = operation.seconds()? as f64;
    (seconds > 0.0).then(|| Leg {
      acceleration: operation.acceleration(),
      seconds,
      grav_comp_off: operation.grav_comp_off(),
    })
  }
}

/// A ship's motion about a body.
struct About {
  /// From the body's centre to her, in metres.
  distance: f64,
  /// Straight up from the body through her.
  up: Vec3,
  /// Her velocity relative to the body.
  velocity: Vec3,
  /// How fast she climbs: negative when she falls.
  climb: f64,
  /// The way she goes round the body (eastward, about the y axis, if she
  /// is not going round at all), and how fast.
  round: Vec3,
  round_speed: f64,
}

impl About {
  fn of(body: &Body, position: Vec3, velocity: Vec3) -> Self {
    let out = position - body.position;
    let distance = out.magnitude();
    let up = if distance > 0.0 { out / distance } else { Vec3::unit_x() };
    let relative = velocity - body.velocity;
    let climb = relative.dot(up);
    let along = relative - up * climb;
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
    About {
      distance,
      up,
      velocity: relative,
      climb,
      round,
      round_speed: along.dot(round),
    }
  }
}

/// The high or low point of a fall round a body.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Apsis {
  /// Seconds from now.
  after: f64,
  /// From the body's centre, in metres.
  distance: f64,
  /// Her velocity relative to the body there: level, as it is at any apsis.
  velocity: Vec3,
}

/// Which end of a fall to look for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
  Lowest,
  Highest,
  Either,
}

/// How long to look down a fall from `position` and `velocity` round `body`
/// for its ends: a full turn round the body if she is bound to it, the fall
/// in if she is passing by inbound, and no time at all if she is leaving.
fn fall_horizon(body: &Body, about: &About) -> f64 {
  let energy = about.velocity.magnitude2() / 2.0 - body.mu / about.distance.max(body.radius);
  let horizon = if energy < 0.0 {
    let half_width = -body.mu / (2.0 * energy);
    1.05 * std::f64::consts::TAU * (half_width.powi(3) / body.mu).sqrt()
  } else if about.climb < 0.0 {
    3.0 * about.distance / -about.climb
  } else {
    0.0
  };
  horizon.min(LONGEST_FALL)
}

/// Let a ship fall from `position` and `velocity` among `bodies`, drive
/// idle, for up to `horizon` seconds, to the next `end` of her path round
/// the body called `name`. `None` if she meets no such end in that time, or
/// meets a surface first, or `work` runs out.
fn fall_to(
  bodies: &[Body], name: &str, position: Vec3, velocity: Vec3, end: End, horizon: f64, work: &mut Work,
) -> Option<Apsis> {
  let body = bodies.iter().find(|body| body.name == name)?;
  let climb_at = |position: Vec3, velocity: Vec3, time: f64| {
    let out = position - body.position_at(time);
    (velocity - body.velocity_at(time)).dot(out) / out.magnitude().max(1.0)
  };
  let (mut position, mut velocity, mut time) = (position, velocity, 0.0);
  let mut climb = climb_at(position, velocity, time);
  let reached: Vec<(&Body, f64)> = bodies.iter().map(|body| (body, body.reach())).collect();
  let mut pull = field(bodies, position, time);
  while time < horizon {
    if !work.take_flight(STEP, bodies) {
      return None;
    }
    let stepped = advance(
      &reached,
      position,
      velocity,
      pull,
      time,
      Vec3::zero(),
      Drive::GravCompOff(0.0),
      STEP,
    );
    pull = stepped.pull_after;
    let climb_after = climb_at(stepped.position, stepped.velocity, time + STEP);
    let hit = bodies
      .iter()
      .any(|other| (stepped.position - other.position_at(time + STEP)).magnitude() <= other.radius);
    if hit {
      return None;
    }
    let turned = if climb < 0.0 && climb_after >= 0.0 {
      Some(End::Lowest)
    } else if climb > 0.0 && climb_after <= 0.0 {
      Some(End::Highest)
    } else {
      None
    };
    if turned.is_some_and(|turned| end == End::Either || end == turned) {
      // Where between the two ends of the step her climb passes zero.
      let fraction = climb / (climb - climb_after);
      let at = time + STEP * fraction;
      let there = position + (stepped.position - position) * fraction;
      let moving = velocity + (stepped.velocity - velocity) * fraction;
      return Some(Apsis {
        after: at,
        distance: (there - body.position_at(at)).magnitude(),
        velocity: moving - body.velocity_at(at),
      });
    }
    (position, velocity, time, climb) = (stepped.position, stepped.velocity, time + STEP, climb_after);
  }
  None
}

/// The speed round a body a ship `distance` from its centre, climbing at
/// `climb`, must have for the far end of her fall to be `radius` from the
/// centre: its low point if she is above that, its high point if below.
/// `None` where no speed round will do it (she is climbing too fast to turn
/// back by then, or is at that radius already).
fn speed_to_reach(mu: f64, distance: f64, climb: f64, radius: f64) -> Option<f64> {
  let squared = (climb * climb + 2.0 * mu * (1.0 / radius - 1.0 / distance)) / ((distance / radius).powi(2) - 1.0);
  (squared.is_finite() && squared >= 0.0).then(|| squared.sqrt())
}

/// A burn with grav-comp off that changes her velocity by `change` m/s, over
/// whole seconds on a drive of `thrust` m/s^2, after falling for `wait`
/// seconds: as much of it as fits in a turn if it is more than a turn's burn.
fn burn_comp_off(change: Vec3, thrust: f64, wait: f64) -> Vec<Operation> {
  #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
  let whole = |seconds: f64| seconds.max(0.0) as u64;
  let seconds = (change.magnitude() / thrust).ceil().max(1.0);
  let burn = if seconds > DELTA_TIME_F64 {
    Operation::GravCompOff {
      acceleration: change.normalize_to(thrust),
      seconds: Some(whole(DELTA_TIME_F64)),
    }
  } else {
    Operation::GravCompOff {
      acceleration: change / seconds,
      seconds: Some(whole(seconds)),
    }
  };
  let fall = (whole(wait) > 0).then(|| Operation::drive_idle(Some(whole(wait))));
  fall.into_iter().chain(std::iter::once(burn)).collect()
}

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
    let about = About::of(body, position, velocity);
    about.distance > 0.0
      && (about.distance - radius).abs() <= ORBIT_TOLERANCE * radius
      && about.climb.abs() <= ORBIT_TOLERANCE * speed
      && (about.round_speed - speed).abs() <= ORBIT_TOLERANCE * speed
  }

  /// What a ship at `position` and `velocity`, with `thrust` m/s^2 of drive,
  /// would do next to take up the orbit, among `bodies` as they are now.
  /// `None` if the body is not among them. Once `work` has run out the answer
  /// is not to be relied on.
  ///
  /// The computer works as a navigator would, in the body's own frame and
  /// with the pull as it really is:
  ///
  /// - **On the orbit** she falls round with the drive idle.
  /// - **Falling toward it**, on a path whose far end touches the orbit, she
  ///   is left to fall, and burns at that end to make the path a circle.
  /// - **Anywhere else** the computer takes the quickest of three ways in:
  ///   one burn round the body that puts the far end of her fall on the
  ///   orbit; a course under power straight onto the orbit; or, for a drive
  ///   too weak for that, a course under power to a gate above the orbit,
  ///   from which she falls.
  ///
  /// [`OrbitOrder::route`] asks this turn by turn to work out her whole plan.
  #[must_use]
  fn step(&self, bodies: &[Body], position: Vec3, velocity: Vec3, thrust: f64, work: &mut Work) -> Option<OrbitStep> {
    let body = bodies.iter().find(|body| body.name == self.body)?;
    let (radius, _) = self.circle(body);
    let fall = |phase, time_left, quiet_for| OrbitStep {
      operations: Vec::new(),
      phase,
      time_left,
      quiet_for,
    };
    if self.holds(body, position, velocity) {
      return Some(fall(OrbitPhase::OnOrbit, Some(0.0), 0.0));
    }
    if thrust <= 0.0 {
      return Some(fall(OrbitPhase::Falling, None, 0.0));
    }
    let about = About::of(body, position, velocity);
    let in_shell = (about.distance - radius).abs() <= ORBIT_TOLERANCE * radius;
    let far_end = if in_shell {
      End::Either
    } else if about.distance > radius {
      End::Lowest
    } else {
      End::Highest
    };
    let near_enough = radius * if in_shell { ORBIT_TOLERANCE } else { APSIS_TOLERANCE };

    // Already falling to the orbit: wait for the far end, and burn there.
    let falling = fall_to(
      bodies,
      &self.body,
      position,
      velocity,
      far_end,
      fall_horizon(body, &about),
      work,
    );
    if let Some(apsis) = falling.filter(|apsis| (apsis.distance - radius).abs() <= near_enough) {
      let change = apsis.velocity.normalize_to((body.mu / apsis.distance).sqrt()) - apsis.velocity;
      let burning = change.magnitude() / thrust;
      let start = apsis.after - burning / 2.0;
      return Some(if change.magnitude() < 0.1 || start >= DELTA_TIME_F64 {
        fall(OrbitPhase::Falling, Some(apsis.after + burning / 2.0), start.max(0.0))
      } else {
        OrbitStep {
          operations: burn_comp_off(change, thrust, start),
          phase: OrbitPhase::Circularising,
          time_left: Some(start.max(0.0) + burning),
          quiet_for: 0.0,
        }
      });
    }

    // At the orbit's height but not going round as it does: burn to.
    if in_shell {
      let change = about.round * (body.mu / about.distance).sqrt() - about.velocity;
      let burning = change.magnitude() / thrust;
      if burning <= 2.0 * DELTA_TIME_F64 {
        return Some(OrbitStep {
          operations: burn_comp_off(change, thrust, 0.0),
          phase: OrbitPhase::Circularising,
          time_left: Some(burning),
          quiet_for: 0.0,
        });
      }
    }

    // Anywhere else: the quickest way in.
    let straight = self.fly_in(bodies, body, &about, position, velocity, thrust, radius, work);
    let gate = (body.mu / (GATE_PULL * thrust)).sqrt();
    let by_gate = (gate > radius * (1.0 + 2.0 * ORBIT_TOLERANCE))
      .then(|| self.fly_in(bodies, body, &about, position, velocity, thrust, gate, work));
    let under_power = match by_gate {
      Some(by_gate) if by_gate.time_left < straight.time_left => by_gate,
      _ => straight,
    };
    let falling = (!in_shell)
      .then(|| self.fall_in(bodies, body, &about, position, velocity, thrust, work))
      .flatten();
    Some(match falling {
      Some(falling) if falling.time_left <= under_power.time_left.map(|time| time * FALL_PREFERENCE) => falling,
      _ => under_power,
    })
  }

  /// A ship's whole way onto the orbit from `position` and `velocity`, with
  /// `thrust` m/s^2 of drive: worked out by asking [`OrbitOrder::step`] and
  /// flying what it says, a turn at a time, as the game will fly it.
  ///
  /// `ahead` gives the bodies as each coming turn starts, the next turn
  /// first: where the planets will really be, so the plan that comes out is
  /// flown to the same place when the turns are played. `None` if the body
  /// is not among them. A way in that takes more than [`MAX_ORBIT_WORK`] to
  /// work out is given up, as one not found.
  #[must_use]
  pub fn route(
    &self, ahead: impl Iterator<Item = Vec<Body>>, position: Vec3, velocity: Vec3, thrust: f64,
  ) -> Option<OrbitRoute> {
    let (mut position, mut velocity) = (position, velocity);
    // A course in under power, flown to its end before the computer is
    // asked again: asking afresh each turn would chase a point that moves
    // as she does.
    let mut course = FlightPlan::of([]);
    let mut quiet_until = 0.0;
    let mut done: Vec<Operation> = Vec::new();
    let mut route = OrbitRoute {
      plan: FlightPlan::of([]),
      path: vec![position],
      end_velocity: velocity,
      on_orbit_after: None,
      impact: None,
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let turn_seconds = DELTA_TIME_F64 as u64;
    let mut any = false;
    let mut work = Work::for_an_orbit();
    for (turn, around) in ahead.take(ROUTE_TURNS).enumerate() {
      any = true;
      #[allow(clippy::cast_precision_loss)]
      let now = turn as f64 * DELTA_TIME_F64;
      let mut worked_afresh = false;
      if course.duration() == 0 && now >= quiet_until {
        let step = self.step(&around, position, velocity, thrust, &mut work)?;
        if work.spent() {
          break;
        }
        if step.phase == OrbitPhase::OnOrbit {
          done.push(Operation::drive_idle(None));
          route.on_orbit_after = Some(now);
          break;
        }
        // Whole turns of falling need no working out again.
        quiet_until = now + (step.quiet_for / DELTA_TIME_F64).floor() * DELTA_TIME_F64;
        worked_afresh = step.phase != OrbitPhase::FlyingIn;
        course = FlightPlan::of(step.operations);
      }
      let mut flown: Vec<Operation> = course.advance_time(turn_seconds).operations().to_vec();
      if worked_afresh {
        // A burn with grav-comp off is worked out again next turn, from where
        // this turn's part of it leaves her.
        course = FlightPlan::of([]);
      }
      // Whatever of the turn her burns leave, she falls.
      let spent: u64 = flown.iter().filter_map(Operation::seconds).sum();
      if spent < turn_seconds {
        flown.push(Operation::drive_idle(Some(turn_seconds - spent)));
      }
      let legs: Vec<Leg> = flown.iter().filter_map(Leg::of).collect();
      let flew = fly_legs(&around, position, velocity, &legs, Some(thrust));
      done.extend(flown);
      (position, velocity) = (flew.position, flew.velocity);
      route.path.push(position);
      route.end_velocity = velocity;
      if let Some(impact) = flew.impact {
        route.impact = Some(impact.body);
        break;
      }
    }
    route.plan = FlightPlan::of(done);
    any.then_some(route)
  }

  /// One burn round the body, here and now, that puts the far end of her
  /// fall on the orbit, if there is one that `work` is enough to find.
  #[allow(clippy::too_many_arguments)]
  fn fall_in(
    &self, bodies: &[Body], body: &Body, about: &About, position: Vec3, velocity: Vec3, thrust: f64, work: &mut Work,
  ) -> Option<OrbitStep> {
    let (radius, _) = self.circle(body);
    let needed = speed_to_reach(body.mu, about.distance, about.climb, radius)?;
    let change = about.round * (needed - about.round_speed);
    let aiming = change.magnitude() / thrust;
    // The burn takes time, and she falls while she makes it: one too long
    // to make in a turn is no way to aim a fall.
    if aiming > DELTA_TIME_F64 {
      return None;
    }
    let far_end = if about.distance > radius {
      End::Lowest
    } else {
      End::Highest
    };
    let mut time_left = |aimed: Vec3, from: Vec3, bodies: &[Body]| {
      let horizon = fall_horizon(body, &About::of(body, from, aimed));
      let apsis = fall_to(bodies, &self.body, from, aimed, far_end, horizon, work)
        .filter(|apsis| (apsis.distance - radius).abs() <= ORBIT_TOLERANCE * radius)?;
      let circularising = ((body.mu / apsis.distance).sqrt() - apsis.velocity.magnitude()).abs() / thrust;
      Some(apsis.after + circularising)
    };
    if change.magnitude() < 1.0 {
      return Some(OrbitStep {
        operations: Vec::new(),
        phase: OrbitPhase::Falling,
        time_left: Some(time_left(velocity, position, bodies)?),
        quiet_for: 0.0,
      });
    }
    // Fly the burn as it will be made, and see that the fall from its end
    // does come to the orbit.
    let operations = burn_comp_off(change, thrust, 0.0);
    let legs: Vec<Leg> = operations.iter().filter_map(Leg::of).collect();
    let burnt = fly_legs(bodies, position, velocity, &legs, Some(thrust));
    if burnt.impact.is_some() {
      return None;
    }
    let burning: f64 = legs.iter().map(|leg| leg.seconds).sum();
    let after = time_left(burnt.velocity, burnt.position, &later(bodies, burning))?;
    Some(OrbitStep {
      operations,
      phase: OrbitPhase::Aiming,
      time_left: Some(burning + after),
      quiet_for: 0.0,
    })
  }

  /// A course under power to a point `distance` from the body's centre,
  /// straight above or below where she is, arriving with the speed round
  /// the body that makes the far end of her fall from there the orbit: the
  /// orbit's own speed if `distance` is the orbit's radius.
  #[allow(clippy::too_many_arguments)]
  fn fly_in(
    &self, bodies: &[Body], body: &Body, about: &About, position: Vec3, velocity: Vec3, thrust: f64, distance: f64,
    work: &mut Work,
  ) -> OrbitStep {
    let (radius, speed) = self.circle(body);
    let arriving = speed_to_reach(body.mu, distance, 0.0, radius).unwrap_or(speed);
    let (course, gravity) = plot_course_within(
      bodies,
      position,
      velocity,
      thrust,
      body.position + about.up * distance,
      body.velocity + about.round * arriving,
      Some(body.velocity),
      body.bending(),
      work,
    );
    #[allow(clippy::cast_precision_loss)]
    let flying = course.plan.duration() as f64;
    // From a gate she then falls half way round the path that touches both.
    let falling = if (distance - radius).abs() > ORBIT_TOLERANCE * radius {
      let half_width = f64::midpoint(distance, radius);
      let at_far_end = arriving * distance / radius;
      std::f64::consts::PI * (half_width.powi(3) / body.mu).sqrt() + (at_far_end - speed).abs() / thrust
    } else {
      0.0
    };
    // A course into the ground is no way in.
    let crashes = gravity.is_some_and(|gravity| gravity.impact.is_some());
    OrbitStep {
      operations: course.plan.operations().to_vec(),
      phase: OrbitPhase::FlyingIn,
      time_left: (!crashes).then_some(flying + falling),
      quiet_for: 0.0,
    }
  }
}

/// How high above the surface a landing course brings a ship to a stop,
/// in metres, before she is set down: well clear of the ground for a course
/// flown to the nearest second.
pub const LANDING_HOVER: f64 = 25_000.0;

/// How high above the surface, in metres, a ship may be and still be set
/// down this turn.
pub const TOUCHDOWN_HEIGHT: f64 = 75_000.0;

/// How fast relative to the surface, in m/s, a ship may be moving and still
/// be set down. Any faster and she is not landing: she is hitting the ground.
pub const TOUCHDOWN_SPEED: f64 = 50.0;

/// How far above the surface a landed ship rests, in metres: on her gear,
/// not in the ground.
const ON_THE_GROUND: f64 = 100.0;

/// Where a landed ship rests: on `body`, `at` from its centre. She moves
/// with it until her pilot lifts off.
#[serde_as]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Landed {
  pub body: String,
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  pub at: Vec3,
}

/// Why a ship cannot land on `body`, or `None` if she can: she must be
/// streamlined, and her drive must beat its pull at the surface so she can
/// come down slowly. `thrust` is her drive in m/s^2.
#[must_use]
pub fn cannot_land(body: &Body, streamlined: bool, thrust: f64) -> Option<String> {
  if !streamlined {
    return Some(format!("only a streamlined hull can land on {}.", body.name));
  }
  let surface_pull = body.mu / (body.radius * body.radius);
  (thrust <= surface_pull).then(|| {
    format!(
      "her drive cannot hold her against {}'s pull of {:.1} G at the surface.",
      body.name,
      surface_pull / G
    )
  })
}

/// Straight up from `body` toward `position`.
fn up_from(body: &Body, position: Vec3) -> Vec3 {
  let out = position - body.position;
  if out.magnitude() > 0.0 {
    out.normalize()
  } else {
    Vec3::unit_x()
  }
}

/// The point straight below a ship at `position` where a landing course
/// stops her, [`LANDING_HOVER`] above `body`'s surface.
#[must_use]
pub fn landing_point(body: &Body, position: Vec3) -> Vec3 {
  body.position + up_from(body, position) * (body.radius + LANDING_HOVER)
}

/// The landing a ship at `position` and `velocity` makes on `body` this
/// turn: she must be low enough and still enough relative to it (see
/// [`TOUCHDOWN_HEIGHT`] and [`TOUCHDOWN_SPEED`]). `None` if she must come
/// down further, or slow down, first.
#[must_use]
pub fn touchdown(body: &Body, position: Vec3, velocity: Vec3) -> Option<Landed> {
  let height = (position - body.position).magnitude() - body.radius;
  let speed = (velocity - body.velocity).magnitude();
  (height <= TOUCHDOWN_HEIGHT && speed <= TOUCHDOWN_SPEED).then(|| Landed {
    body: body.name.clone(),
    at: up_from(body, position) * (body.radius + ON_THE_GROUND),
  })
}

/// The course that brings a ship with `thrust` m/s^2 of drive to a stop
/// above `body`, ready to set down, planned among `bodies` with no more than
/// `work`.
#[must_use]
pub(crate) fn landing_course(
  bodies: &[Body], body: &Body, position: Vec3, velocity: Vec3, thrust: f64, work: &mut Work,
) -> (FlightPathResult, Option<CourseGravity>) {
  plot_course_within(
    bodies,
    position,
    velocity,
    thrust,
    landing_point(body, position),
    body.velocity,
    Some(body.velocity),
    body.bending(),
    work,
  )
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
/// if that is safe, otherwise everything she has straight away from it. A stop
/// that takes more than [`MAX_AVOID_WORK`] to work out doesn't count as safe.
#[must_use]
pub fn avoid(bodies: &[Body], body: &Body, position: Vec3, velocity: Vec3, thrust: f64) -> Avoidance {
  avoid_within(bodies, body, position, velocity, thrust, &mut Work::for_every_ship_avoiding())
}

/// [`avoid`], for one of several ships that share `work` between them.
///
/// # Arguments
/// * `bodies` - The planets and stars, as the turn starts.
/// * `body` - The one she is to avoid.
/// * `position` - Where she is.
/// * `velocity` - How she is moving, in m/s.
/// * `thrust` - What her drive can do, in m/s^2.
/// * `work` - What is left for her and the ships after her. She takes no more
///   than [`MAX_AVOID_WORK`] of it.
///
/// # Returns
/// What she does. With no work left she doesn't look for a safe stop.
#[must_use]
pub(crate) fn avoid_within(
  bodies: &[Body], body: &Body, position: Vec3, velocity: Vec3, thrust: f64, work: &mut Work,
) -> Avoidance {
  let out = position - body.position;
  let away = if out.magnitude() > 0.0 {
    out.normalize()
  } else {
    Vec3::unit_x()
  };
  let allowed = work.left.min(MAX_AVOID_WORK);
  if allowed > 0 {
    let height = out.magnitude().max(body.radius * SAFE_HEIGHT);
    let mut own = Work {
      left: allowed,
      spent: false,
    };
    let (stop, gravity) = plot_course_within(
      bodies,
      position,
      velocity,
      thrust,
      body.position + away * height,
      body.velocity,
      Some(body.velocity),
      body.bending(),
      &mut own,
    );
    // Work she ran out of counts as used, or the last of it would never go.
    work.left -= if own.spent() { allowed } else { allowed - own.left };
    if !own.spent() && gravity.as_ref().is_none_or(|gravity| gravity.impact.is_none()) {
      return Avoidance::Stop(stop.plan);
    }
  }
  let (flee, gravity) = held_burn(bodies, position, velocity, away * thrust, thrust);
  if gravity.is_some_and(|gravity| gravity.impact.is_some()) {
    Avoidance::Doomed(flee.plan)
  } else {
    Avoidance::Flee(flee.plan)
  }
}

/// The body a ship at `position` and `velocity`, with `thrust` m/s^2 of
/// drive, meets if she flies `plan` among `bodies` over the coming `turns`,
/// if she meets one. The bodies are taken to go on as they are going now,
/// which is near enough over a few turns.
#[must_use]
pub fn plan_impact(
  bodies: &[Body], position: Vec3, velocity: Vec3, plan: &FlightPlan, thrust: f64, turns: u32,
) -> Option<String> {
  let horizon = f64::from(turns) * DELTA_TIME_F64;
  if !within_reach(bodies, position, velocity.magnitude(), thrust, horizon) {
    return None;
  }
  let mut left = horizon;
  let mut legs: Vec<Leg> = Vec::new();
  for operation in plan.operations() {
    #[allow(clippy::cast_precision_loss)]
    let seconds = operation.seconds().map_or(left, |seconds| (seconds as f64).min(left));
    if seconds > 0.0 {
      legs.push(Leg {
        acceleration: operation.acceleration(),
        seconds,
        grav_comp_off: operation.grav_comp_off(),
      });
      left -= seconds;
    }
  }
  if left > 0.0 {
    // With her plan done she coasts, held against any pull.
    legs.push(Leg {
      acceleration: Vec3::zero(),
      seconds: left,
      grav_comp_off: false,
    });
  }
  fly_legs(bodies, position, velocity, &legs, Some(thrust))
    .impact
    .map(|impact| impact.body)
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
  let mut work = Work::for_one_course();
  let flown = fly_pieces(bodies, start_pos, start_vel, &pieces, thrust, &mut work);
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
/// a surface if it meets one, or where [`MAX_COURSE_WORK`] runs out.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn plot_course_among(
  bodies: &[Body], start_pos: Vec3, start_vel: Vec3, thrust: f64, end_pos: Vec3, end_vel: Vec3,
  target_vel: Option<Vec3>, target_accel: Option<Vec3>,
) -> (FlightPathResult, Option<CourseGravity>) {
  plot_course_within(
    bodies,
    start_pos,
    start_vel,
    thrust,
    end_pos,
    end_vel,
    target_vel,
    target_accel,
    &mut Work::for_one_course(),
  )
}

/// [`plot_course_among`], using no more than `work`.
///
/// # Arguments
/// * `bodies` - The planets and stars, as the flight starts.
/// * `start_pos` - Where the ship is.
/// * `start_vel` - How she is moving, in m/s.
/// * `thrust` - What her drive can do, in m/s^2.
/// * `end_pos` - Where she is bound: where the target is now, if it moves.
/// * `end_vel` - How she is to be moving when she arrives, in m/s.
/// * `target_vel` - How the target moves, in m/s, if it does.
/// * `target_accel` - What the target is burning, in m/s^2, if that is known.
/// * `work` - What working the course out may take, less what it took.
///
/// # Returns
/// The course, and what gravity did to it if any body reached her. If
/// [`Work::spent`] is then `true`, the work ran out first and the course is
/// not to be relied on.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn plot_course_within(
  bodies: &[Body], start_pos: Vec3, start_vel: Vec3, thrust: f64, end_pos: Vec3, end_vel: Vec3,
  target_vel: Option<Vec3>, target_accel: Option<Vec3>, work: &mut Work,
) -> (FlightPathResult, Option<CourseGravity>) {
  let plot = |budget| plot_course(start_pos, start_vel, budget, end_pos, end_vel, target_vel, target_accel);
  let mut budget = thrust;
  let mut course = plot(budget);
  work.take_plot(&course);
  #[allow(clippy::cast_precision_loss)]
  let duration = course.plan.iter().map(|leg| leg.1 as f64).sum::<f64>();
  if !within_reach(bodies, start_pos, start_vel.magnitude(), thrust, duration.max(DELTA_TIME_F64)) {
    return (course, None);
  }
  let mut flown = fly_course(bodies, start_pos, start_vel, &course, thrust, work);
  // A drive that cannot hold her still plans something: the flown path then
  // shows her falling.
  let least = (thrust * 0.01).max(1e-3);
  // A course holds if the pull it meets leaves her the drive it was planned
  // with (give or take a little). A course that runs into the body meets the
  // full pull at its surface, which can leave almost nothing; the slower
  // course planned with that often stays well clear, and leaves more. So the
  // budget is walked both ways, and the strongest course that holds is kept.
  let slack = thrust * 0.02;
  let mut best: Option<(f64, FlightPathResult, FlownCourse)> = None;
  for _ in 0..6 {
    let left = (thrust - flown.strongest_pull).max(least);
    let settled = (left - budget).abs() <= slack;
    let holds = left >= budget - slack && flown.impact.is_none();
    if holds && best.as_ref().is_none_or(|(held, _, _)| budget > *held) {
      best = Some((budget, course, flown));
    } else if settled {
      best.get_or_insert((budget, course, flown));
      break;
    }
    if settled || work.spent() {
      break;
    }
    budget = left;
    course = plot(budget);
    work.take_plot(&course);
    flown = fly_course(bodies, start_pos, start_vel, &course, thrust, work);
  }
  // Nothing settled or held: the last course tried, falling as it may.
  let (budget, mut course, flown) = best.unwrap_or_else(|| {
    let course = plot(budget);
    let flown = fly_course(bodies, start_pos, start_vel, &course, thrust, work);
    (budget, course, flown)
  });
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

  /// Chasing a fast-moving world to a point just above it: at full thrust
  /// the course runs into the world, where the pull is all her drive has.
  /// The slower course stays clear and still leaves her a sixth of her
  /// drive; she must not be left crawling at the 1% floor.
  #[test]
  fn a_course_that_would_hit_a_world_is_slowed_only_as_far_as_it_must_be() {
    let world = Body {
      name: "World".into(),
      position: Vec3::new(-614e3, 0.0, 4.39e11 / 1000.0),
      velocity: Vec3::new(-85.3, 0.0, 29_785.0),
      accel: Vec3::zero(),
      mu: 3.986e14,
      radius: 6.371e6,
    };
    let start = Vec3::new(6.994e6, 1.7995e7, 2.7119e7);
    let velocity = Vec3::new(-1.0, -1.0, 2059.0);
    let end = world.position - (world.position - start).normalize_to(7.008e6);
    let (_, gravity) = plot_course_among(
      std::slice::from_ref(&world),
      start,
      velocity,
      G,
      end,
      world.velocity,
      Some(world.velocity),
      None,
    );
    let gravity = gravity.expect("the world pulls");
    assert!(gravity.impact.is_none(), "{gravity:?}");
    assert!(gravity.planned_thrust > 0.15, "{gravity:?}");
    assert!(gravity.planned_thrust + gravity.strongest_pull <= 1.02, "{gravity:?}");
  }

  const TURN: f64 = 360.0;

  /// A body with a 6,000 km radius that pulls at 1 G on its surface.
  fn world() -> Body {
    let radius = 6.0e6;
    Body {
      name: "World".to_string(),
      position: Vec3::zero(),
      velocity: Vec3::zero(),
      accel: Vec3::zero(),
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
    assert_eq!(course.plan.first().0, accel);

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
    assert_relative_eq!(plan.first().0, Vec3::new(G, 0.0, 0.0), epsilon = 1e-9);
  }

  #[test]
  fn ships_avoiding_a_world_share_the_work_and_flee_when_it_is_gone() {
    let world = world();
    let bodies = [world.clone()];
    let up = Vec3::new(world.radius + 2.0e6, 0.0, 0.0);
    let falling = Vec3::new(-1000.0, 0.0, 0.0);
    let mut work = Work::for_every_ship_avoiding();
    let first = avoid_within(&bodies, &world, up, falling, 3.0 * G, &mut work);
    assert!(matches!(first, Avoidance::Stop(_)));
    let used = MAX_ALL_AVOID_WORK - work.left;
    assert!(used > 0 && used <= MAX_AVOID_WORK, "{used}");

    // Too little left to find the stop: she takes all of it and flees.
    work.left = used / 2;
    let next = avoid_within(&bodies, &world, up, falling, 3.0 * G, &mut work);
    assert!(matches!(next, Avoidance::Flee(_)));
    assert_eq!(work.left, 0);
    let last = avoid_within(&bodies, &world, up, falling, 3.0 * G, &mut work);
    assert!(matches!(last, Avoidance::Flee(_)));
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
    let step = order
      .step(&bodies, on, going_round, 3.0 * G, &mut Work::for_one_course())
      .unwrap();
    assert_eq!(step.phase, OrbitPhase::OnOrbit);
    assert_eq!(step.operations, Vec::<Operation>::new());
    // A turn with grav-comp off and her drive idle keeps her on it.
    let fell = fly_with(&bodies, on, going_round, &[(Vec3::zero(), TURN)], Drive::GravCompOff(3.0 * G));
    assert!(order.holds(&world, fell.position, fell.velocity));
    // Holding station instead does not: she is no longer going round.
    let held = fly(&bodies, on, going_round, &[(Vec3::zero(), TURN)], Some(3.0 * G));
    assert!(!order.holds(&world, held.position, held.velocity));
  }

  #[test]
  fn a_moving_body_carries_its_pull_with_it() {
    let mut world = world();
    world.velocity = Vec3::new(0.0, 10_000.0, 0.0);
    let ship = Vec3::new(0.0, 10_000.0 * TURN + 2.0 * world.radius, 0.0);
    let pull = field(&[world], ship, TURN);
    assert_relative_eq!(pull.y, -G / 4.0, max_relative = 1e-9);
  }

  /// A moon going round a giant a thousand times as heavy, far enough off
  /// that the giant pulls it at a two-hundredth of a G: out of the giant's
  /// reach, so nothing near the moon would feel the giant for itself.
  fn moon_and_giant() -> (Body, Body) {
    let mut moon = world();
    moon.name = "Moon".to_string();
    let mut giant = world();
    giant.name = "Giant".to_string();
    giant.mu *= 1000.0;
    giant.position = Vec3::new(-(giant.mu / (0.005 * G)).sqrt(), 0.0, 0.0);
    moon.accel = Vec3::new(-0.005 * G, 0.0, 0.0);
    (moon, giant)
  }

  #[test]
  fn a_ship_near_a_body_going_round_another_falls_round_it_too() {
    let (moon, giant) = moon_and_giant();
    // The moon's path bends: a straight line would put it 3 km further out.
    let bend = moon.position_at(TURN) - (moon.position + moon.velocity * TURN);
    assert_relative_eq!(bend.x, -0.005 * G * TURN * TURN / 2.0, max_relative = 1e-12);
    assert_relative_eq!(later(std::slice::from_ref(&moon), TURN)[0].velocity.x, -0.005 * G * TURN);

    // A ship near the moon feels the moon, and the giant as the moon does,
    // so the two fall round the giant together.
    let near = Vec3::new(0.0, 2.0 * moon.radius, 0.0);
    let pull = field(&[moon.clone(), giant.clone()], near, 0.0);
    assert_relative_eq!(pull.y, -G / 4.0, max_relative = 1e-3);
    assert_relative_eq!(pull.x, moon.accel.x, max_relative = 1e-3);
    // That is the giant's own pull on her, not something the moon hands on:
    // without the giant there she feels the moon alone.
    let alone = field(std::slice::from_ref(&moon), near, 0.0);
    assert_relative_eq!(alone.y, -G / 4.0, max_relative = 1e-9);
    assert_relative_eq!(alone.x, 0.0);
    // Out of reach of both she feels nothing: deep space is as it was.
    let far = Vec3::new(0.0, 100.0 * moon.radius, 0.0);
    assert_eq!(field(&[moon, giant], far, 0.0), Vec3::zero());
  }

  #[test]
  fn the_path_a_ship_falls_along_has_a_low_point_and_perhaps_a_high_one() {
    let world = world();
    let up = Vec3::new(world.radius + 2.0e6, 0.0, 0.0);
    let round = (world.mu / up.x).sqrt();
    // Going round at the speed that holds a circle: both ends at her height.
    let circle = FallPath::round(&world, up, Vec3::new(0.0, 0.0, round));
    assert_relative_eq!(circle.low, 2.0e6, max_relative = 1e-6);
    assert_relative_eq!(circle.high.unwrap(), 2.0e6, max_relative = 1e-6);
    // Faster, and she swings out higher before coming back to where she is.
    let swing = FallPath::round(&world, up, Vec3::new(0.0, 0.0, 1.2 * round));
    assert_relative_eq!(swing.low, 2.0e6, max_relative = 1e-6);
    assert!(swing.high.unwrap() > 4.0e6, "{swing:?}");
    // Fast enough and the world does not hold her at all.
    assert!(FallPath::round(&world, up, Vec3::new(0.0, 0.0, 1.5 * round)).high.is_none());
    // Standing still she falls straight in.
    assert!(FallPath::round(&world, up, Vec3::zero()).low < 0.0);
  }

  #[test]
  fn the_speed_to_reach_an_orbit_from_above_is_that_of_the_path_touching_both() {
    let world = world();
    let (orbit, from) = (world.radius + 1.0e6, world.radius + 9.0e6);
    // At the high point of a path between the two, as any text gives it.
    let textbook = (world.mu * (2.0 / from - 2.0 / (from + orbit))).sqrt();
    assert_relative_eq!(
      speed_to_reach(world.mu, from, 0.0, orbit).unwrap(),
      textbook,
      max_relative = 1e-12
    );
    // Falling as she goes, she needs less speed round to come down to it.
    assert!(speed_to_reach(world.mu, from, -500.0, orbit).unwrap() > 0.0);
    // Below the orbit and climbing too fast to turn back by its height: none will do.
    assert!(speed_to_reach(world.mu, world.radius + 1.0e5, 5000.0, orbit).is_none());
  }

  /// A weak ship is flown to a gate above the orbit and falls from there; a
  /// strong one is flown straight on. Either way every burn and fall is in
  /// the plan, the parts flown with grav-comp off marked as such.
  #[test]
  fn the_way_onto_an_orbit_is_a_whole_plan_of_burns_and_falls() {
    let world = world();
    let order = OrbitOrder {
      body: "World".to_string(),
      altitude: 6.0e5,
    };
    let above = Vec3::new(world.radius + 1.4e7, 0.0, 0.0);
    let ahead = || std::iter::successors(Some(vec![world.clone()]), |bodies| Some(later(bodies, TURN)));

    let weak = order.route(ahead(), above, Vec3::zero(), G).unwrap();
    assert!(weak.on_orbit_after.is_some() && weak.impact.is_none());
    let operations = weak.plan.operations();
    let burns = |op: &Operation| op.acceleration() != Vec3::zero();
    assert!(operations.iter().any(|op| op.grav_comp_off() && burns(op)), "{operations:?}");
    assert!(
      operations
        .iter()
        .any(|op| op.grav_comp_off() && !burns(op) && op.seconds().is_some()),
      "{operations:?}"
    );
    assert_eq!(operations.last(), Some(&Operation::drive_idle(None)));
    // Nothing in it asks more of her drive than it has.
    assert_eq!(weak.plan.within_limit(G), Ok(()));

    let strong = order.route(ahead(), above, Vec3::zero(), 6.0 * G).unwrap();
    assert!(matches!(strong.plan.operations().first(), Some(Operation::Burn { .. })));
    assert!(strong.on_orbit_after.unwrap() < weak.on_orbit_after.unwrap());
    // Where each plan ends, she is on the orbit.
    for route in [&weak, &strong] {
      #[allow(clippy::cast_precision_loss)]
      let turns = (route.path.len() - 1) as f64;
      let there = later(std::slice::from_ref(&world), turns * TURN);
      assert!(order.holds(&there[0], *route.path.last().unwrap(), route.end_velocity));
    }
  }

  #[test]
  fn work_that_runs_out_stays_run_out() {
    let bodies = [world(), world()];
    let mut work = Work { left: 10, spent: false };
    // A step costs one for the ship and one for each body.
    assert!(work.take_flight(2.0 * STEP, &bodies));
    assert!(!work.spent());
    assert!(!work.take_flight(2.0 * STEP, &bodies));
    assert!(work.spent());
    assert!(!work.take(1));
  }

  /// A course among bodies stops being flown when the work runs out, and says
  /// so, where one with work to spare gets to the end.
  #[test]
  fn a_course_is_flown_no_further_than_its_work_allows() {
    let start = Vec3::new(3.0e7, 0.0, 0.0);
    let end = Vec3::new(3.0e7, 1.0e9, 0.0);
    let fly = |work: &mut Work| {
      let still = Vec3::zero();
      plot_course_within(&[world()], start, still, 2.0 * G, end, still, None, None, work).0
    };
    let mut plenty = Work::for_one_course();
    let whole = fly(&mut plenty);
    assert!(!plenty.spent());
    let mut little = Work {
      left: PLOT_WORK + 1_000,
      spent: false,
    };
    let part = fly(&mut little);
    assert!(little.spent());
    assert!(part.path.len() < whole.path.len());
  }

  /// The computer looks for a safe stop no further than its work allows. One it
  /// finds among a few worlds it gives up on among many, and burns away.
  #[test]
  fn a_stop_that_takes_too_much_work_is_not_taken_for_a_safe_one() {
    let world = world();
    let avoiding = |worlds| {
      let bodies = vec![world.clone(); worlds];
      let start = Vec3::new(1.0e10, 0.0, 0.0);
      avoid(&bodies, &world, start, Vec3::new(-2.0e5, 0.0, 0.0), G)
    };
    assert!(matches!(avoiding(1), Avoidance::Stop(_)), "{:?}", avoiding(1));
    assert!(matches!(avoiding(100), Avoidance::Flee(_)), "{:?}", avoiding(100));
  }
}
