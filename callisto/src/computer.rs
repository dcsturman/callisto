// Existing code, not yet checked against docs/code_review_guide.md.
#![cfg_attr(feature = "solver_corpus", expect(clippy::unwrap_used))]

use cgmath::{InnerSpace, Zero};
use std::fmt::Debug;

use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use ts_rs::TS;

use crate::entity::{Vec3, DEFAULT_ACCEL_DURATION, DELTA_TIME_F64, G};
use crate::missile::IMPACT_DISTANCE;
use crate::payloads::Vec3asVec;
use crate::ship::FlightPlan;
use crate::{debug, info};

// Wiggle room when setting thrust limits as floating point numbers can make reasonable conversations not work.
pub const MAX_ACCEL_WIGGLE_ROOM: f64 = 0.1 * G;

/// Floors for the two "how far off is this answer" fractions below, in metres
/// and metres per second. They stand in for the size of the change asked for
/// when that change is nothing at all.
const POSITION_FLOOR: f64 = 1.0;
const VELOCITY_FLOOR: f64 = 1.0;
/// How far off a rendezvous by flight time may be, as a fraction of the change
/// asked for. It is exact but for rounding, so this only screens out a root
/// the scan mistook.
const BY_FLIGHT_TIME_OFF: f64 = 1e-6;

/// There is no rendezvous: no two full-thrust burns arrive at the end
/// position with the end velocity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoRendezvous;

/// Which rung of the course ladder produced a plan.
///
/// The navigation computer never answers "no" for a reachable target. It tries
/// three things in order, each weaker than the last, and reports which one it
/// landed on so the pilot knows what the plan actually promises:
///
/// * `Intercept` -- arrive at the target and match its velocity. The full
///   rendezvous, solved by [`FlightParams`].
/// * `Pursuit` -- cross the target's projected position at whatever velocity
///   that takes. One burn, any arrival speed, solved by [`TargetParams`], which
///   is the missile guidance problem pointed at a ship.
/// * `Shadow` -- the target is pulling away faster than we can close, so no
///   course reaches it. Burn flat out at where it will be next turn, which is
///   the direction that lets the range grow least. Closed form; cannot fail.
///
/// Re-plotting each turn walks back up the ladder as the geometry improves.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy, Default, TS)]
pub enum PathMode {
  #[default]
  Intercept,
  Pursuit,
  Shadow,
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug, PartialEq, TS)]
pub struct FlightPathResult {
  #[serde_as(as = "Vec<Vec3asVec>")]
  #[ts(as = "Vec<[f64; 3]>")]
  pub path: Vec<Vec3>,
  #[serde_as(as = "Vec3asVec")]
  #[ts(as = "[f64; 3]")]
  pub end_velocity: Vec3,
  pub plan: FlightPlan,
  /// Absent on the wire from anything written before the ladder existed, and
  /// every such plan was a rendezvous.
  #[serde(default)]
  pub mode: PathMode,
}

/**
 * Parameters for this are mostly as you might expect. The starting and ending position, the starting and ending velocity.
 * Max acceleration limits the solution to use no more than this specified acceleration..
 * The target velocity is optional and a bit unusual.  If provided, its the velocity of the target and the end position
 * should be adjusted based on the time of the entire solution plan so that the target is reached at the end of the plan given
 * this velocity.  The other tricky part is while the flight plan likely won't have a duration of an exact number of turns,
 * we should account for the target velocity for a number of full rounds.
 */
pub struct FlightParams {
  pub start_pos: Vec3,
  pub end_pos: Vec3,
  pub start_vel: Vec3,
  pub end_vel: Vec3,
  // Can take into account a target's velocity instead of just an end position.
  // If we want to do that, then this is Some(target_vel) else None.
  // In this case end_pos is the _current_ end_pos not the ultimate end position.
  pub target_velocity: Option<Vec3>,
  // Similar to target_velocity, if we want to account for a target's
  // acceleration, we use this field.
  pub target_acceleration: Option<Vec3>,
  // max_acceleration allowed in m/sec^2 (not G's)
  pub max_acceleration: f64,
}

impl Debug for FlightParams {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "FlightParams {{ start_pos: {:?}, end_pos: {:?}, start_vel: {:?}, end_vel: {:?}, target_velocity: {:?}, target_acceleration: {:?}, max_acceleration: {:?} }}", self.start_pos, self.end_pos, self.start_vel, self.end_vel, self.target_velocity, self.target_acceleration, self.max_acceleration)
  }
}
impl FlightParams {
  pub fn new(
    start_pos: Vec3, end_pos: Vec3, start_vel: Vec3, end_vel: Vec3, target_velocity: Option<Vec3>,
    target_acceleration: Option<Vec3>, max_acceleration: f64,
  ) -> Self {
    FlightParams {
      start_pos,
      end_pos,
      start_vel,
      end_vel,
      target_velocity,
      target_acceleration,
      max_acceleration,
    }
  }

  pub fn pos_eq(&self, a_1: Vec3, a_2: Vec3, t_1: f64, t_2: f64) -> Vec3 {
    a_1 * t_1 * t_1 / 2.0
      + a_2 * t_2 * t_2 / 2.0
      + (a_1 * t_1 + self.start_vel) * t_2
      + self.start_vel * t_1
      + self.start_pos
      - (self.end_pos
        + if let Some(target_vel) = self.target_velocity {
          // This line is problematic as its not continuous.
          //target_vel * ((t_2 + t_1) / DELTA_TIME_F64).ceil() * DELTA_TIME_F64
          target_vel * (t_2 + t_1)
        } else {
          Vec3::zero()
        }
        + if let Some(target_accel) = self.target_acceleration {
          target_accel * (t_2 + t_1).powi(2) / 2.0
        } else {
          Vec3::zero()
        })
  }

  pub fn vel_eq(&self, a_1: Vec3, a_2: Vec3, t_1: f64, t_2: f64) -> Vec3 {
    self.start_vel + a_1 * t_1 + a_2 * t_2
      - (self.end_vel
        + if let Some(target_accel) = self.target_acceleration {
          target_accel * (t_1 + t_2)
        } else {
          Vec3::zero()
        })
  }

  /// The earliest rendezvous, found by searching on the flight time alone:
  /// two full-thrust burns `(a_1, a_2, t_1, t_2)` that arrive at the end
  /// position with the end velocity, or `None` if there is none.
  ///
  /// Write each burn as the velocity it adds, `u = a_1 t_1` and `w = a_2 t_2`,
  /// and the whole flight as `T = t_1 + t_2`. The velocity and position
  /// equations are then linear in `u` and `w`:
  ///
  /// ```text
  /// u + w                     = W(T) = end_vel + a_T T - start_vel
  /// u (T - t_1/2) + w (T - t_1)/2 = P(T) = end_pos + v_T T + a_T T^2/2 - start_pos - start_vel T
  /// ```
  ///
  /// so for a given `T` and `t_1`, `u = (2P - W (T - t_1)) / T`, a straight
  /// line in `t_1`. Full thrust on the first burn, `|u| = A t_1`, is then a
  /// quadratic in `t_1`, and full thrust on the second, `|W - u| = A (T - t_1)`,
  /// leaves one equation in `T` alone, `f(T) = 0`. That is not solvable in
  /// closed form (clearing the roots leaves a polynomial of high degree), so
  /// `f` is evaluated at flight times from a second to three years in small
  /// multiplicative steps, on both branches of the quadratic, and the first
  /// change of sign is refined by bisection. The edges of each stretch where
  /// a branch exists are refined too, so a short one is not stepped over.
  ///
  /// This replaced a general eight-variable solver run from up to a hundred
  /// random starts. Measured on 2,157 courses from real games, it found every
  /// rendezvous that solver found and ten more, always the earliest, in
  /// about 30 µs rather than 1.5 ms; and 66 of the old solver's "rendezvous"
  /// did not in fact arrive.
  #[must_use]
  pub fn by_flight_time(&self) -> Option<(Vec3, Vec3, f64, f64)> {
    if self.max_acceleration <= 0.0 {
      return None;
    }
    let search = FlightTimeSearch {
      params: self,
      target_vel: self.target_velocity.unwrap_or_else(Vec3::zero),
      target_accel: self.target_acceleration.unwrap_or_else(Vec3::zero),
    };
    let low = search.first_root(Branch::Low, None);
    let t = search.first_root(Branch::High, low).or(low)?;
    [Branch::Low, Branch::High]
      .into_iter()
      .find_map(|branch| search.burns(t, branch))
  }

  /// Plot the earliest rendezvous: two full-thrust burns that arrive at the
  /// end position with the end velocity.
  ///
  /// # Errors
  /// Returns an error if there is none.
  pub fn compute_flight_path(&self) -> Result<FlightPathResult, NoRendezvous> {
    // Already there, at the right speed: nothing to do.
    if cgmath::ulps_eq!(self.start_pos, self.end_pos) && cgmath::ulps_eq!(self.start_vel, self.end_vel) {
      info!("(compute_flight_path) No need to compute flight path.");
      return Ok(FlightPathResult {
        path: vec![self.start_pos],
        end_velocity: self.start_vel,
        plan: FlightPlan::new((Vec3::zero(), 0).into(), Some((Vec3::zero(), 0).into())),
        mode: PathMode::Intercept,
      });
    }
    let (a_1, a_2, t_1, t_2) = self.by_flight_time().ok_or(NoRendezvous)?;
    let (path, end_velocity) = self.build_path(&a_1, &a_2, t_1, t_2);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (t_1, t_2) = (t_1.round() as u64, t_2.round() as u64);
    Ok(FlightPathResult {
      path,
      end_velocity,
      // The server always works in m/s^2; UX must convert.
      plan: FlightPlan::new((a_1, t_1).into(), Some((a_2, t_2).into())),
      mode: PathMode::Intercept,
    })
  }

  fn build_path(&self, a_1: &Vec3, a_2: &Vec3, t_1: f64, t_2: f64) -> (Vec<Vec3>, Vec3) {
    build_path_from(self.start_pos, self.start_vel, a_1, a_2, t_1, t_2)
  }
}

/// Flight times the rendezvous search scans, from the first to the last in
/// this many multiplicative steps: a second to about three years.
const SCAN_STEPS: u32 = 1_600;
const SCAN_FIRST: f64 = 1.0;
const SCAN_LAST: f64 = 1e8;
/// Halvings when refining a root or an edge: far below a second.
const BISECTIONS: u32 = 80;

/// Which root of the first burn's quadratic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Branch {
  Low,
  High,
}

/// The rendezvous search of [`FlightParams::by_flight_time`]: everything
/// worked out for one flight time `t`, and the scan over `t`.
struct FlightTimeSearch<'a> {
  params: &'a FlightParams,
  target_vel: Vec3,
  target_accel: Vec3,
}

impl FlightTimeSearch<'_> {
  /// The velocity the two burns must add between them, `W(t)`, and the
  /// displacement they must make beyond coasting, `P(t)`.
  fn totals(&self, t: f64) -> (Vec3, Vec3) {
    let p = self.params;
    let w = p.end_vel + self.target_accel * t - p.start_vel;
    let d = p.end_pos + self.target_vel * t + self.target_accel * t * t / 2.0 - p.start_pos - p.start_vel * t;
    (w, d)
  }

  /// For a flight of `t`: the first burn's duration on this branch, and how
  /// far the second burn is from full thrust (zero at a rendezvous), or
  /// `None` where the branch has no first burn that fits in the flight.
  fn at(&self, t: f64, branch: Branch) -> Option<(f64, f64)> {
    let thrust = self.params.max_acceleration;
    let (w_total, p_total) = self.totals(t);
    // u = offset + slope t1; full thrust on the first burn, |u| = A t1, is
    // (slope.slope - A^2) t1^2 + 2 (offset.slope) t1 + offset.offset = 0.
    let offset = (p_total * 2.0 - w_total * t) / t;
    let slope = w_total / t;
    let qa = slope.dot(slope) - thrust * thrust;
    let qb = 2.0 * offset.dot(slope);
    let qc = offset.dot(offset);
    let t_1 = if qa.abs() < 1e-12 * thrust * thrust {
      // Linear: one root, counted as the low branch.
      if branch == Branch::High || qb.abs() < f64::MIN_POSITIVE {
        return None;
      }
      -qc / qb
    } else {
      let disc = qb * qb - 4.0 * qa * qc;
      if disc < 0.0 {
        return None;
      }
      let (r1, r2) = ((-qb - disc.sqrt()) / (2.0 * qa), (-qb + disc.sqrt()) / (2.0 * qa));
      match branch {
        Branch::Low => r1.min(r2),
        Branch::High => r1.max(r2),
      }
    };
    if !(0.0..=t).contains(&t_1) {
      return None;
    }
    let u = offset + slope * t_1;
    Some((t_1, (w_total - u).magnitude() - thrust * (t - t_1)))
  }

  /// The flight time nearest `invalid` where the branch still exists,
  /// starting from `valid` where it does, and the miss there.
  fn edge(&self, valid: f64, invalid: f64, branch: Branch) -> Option<(f64, f64)> {
    let (mut good, mut bad) = (valid, invalid);
    for _ in 0..BISECTIONS {
      let mid = f64::midpoint(good, bad);
      if self.at(mid, branch).is_some() {
        good = mid;
      } else {
        bad = mid;
      }
    }
    self.at(good, branch).map(|(_, miss)| (good, miss))
  }

  /// The root between two flight times whose misses differ in sign.
  fn root(&self, (mut t_lo, mut f_lo): (f64, f64), (mut t_hi, _): (f64, f64), branch: Branch) -> Option<f64> {
    for _ in 0..BISECTIONS {
      let mid = f64::midpoint(t_lo, t_hi);
      let (_, f_mid) = self.at(mid, branch)?;
      if f_mid == 0.0 {
        return Some(mid);
      }
      if f_mid.signum() == f_lo.signum() {
        (t_lo, f_lo) = (mid, f_mid);
      } else {
        t_hi = mid;
      }
    }
    Some(t_hi)
  }

  /// The earliest rendezvous on one branch, earlier than `before` if given.
  ///
  /// Steps outward through flight times looking for the miss to change sign.
  /// Where the branch starts or stops existing between two steps, the edge
  /// is found and tested too, so a short stretch is not stepped over.
  fn first_root(&self, branch: Branch, before: Option<f64>) -> Option<f64> {
    let ratio = (SCAN_LAST / SCAN_FIRST).powf(1.0 / f64::from(SCAN_STEPS));
    let crosses = |lo: (f64, f64), hi: (f64, f64)| lo.1 == 0.0 || lo.1.signum() != hi.1.signum();
    let mut last: Option<(f64, f64)> = None;
    let mut last_t = SCAN_FIRST;
    let mut t = SCAN_FIRST;
    for _ in 0..=SCAN_STEPS {
      if before.is_some_and(|before| t >= before) {
        return None;
      }
      let here = self.at(t, branch).map(|(_, miss)| (t, miss));
      let pair = match (last, here) {
        (Some(lo), Some(hi)) => Some((lo, hi)),
        // Leaving a stretch where the branch exists: test up to its end.
        (Some(lo), None) => self.edge(lo.0, t, branch).map(|hi| (lo, hi)),
        // Entering one: test from its start.
        (None, Some(hi)) => self.edge(t, last_t, branch).map(|lo| (lo, hi)),
        (None, None) => None,
      };
      if let Some(found) = pair
        .filter(|(lo, hi)| crosses(*lo, *hi))
        .and_then(|(lo, hi)| self.root(lo, hi, branch))
      {
        return Some(found);
      }
      last = here;
      last_t = t;
      t *= ratio;
    }
    None
  }

  /// The two burns for a flight of `t` on this branch, if they arrive.
  fn burns(&self, t: f64, branch: Branch) -> Option<(Vec3, Vec3, f64, f64)> {
    let params = self.params;
    let thrust = params.max_acceleration;
    let (t_1, _) = self.at(t, branch)?;
    let t_2 = t - t_1;
    let (w_total, p_total) = self.totals(t);
    let u = (p_total * 2.0 - w_total * t_2) / t;
    let w = w_total - u;
    // A burn of no length can point anywhere; point it as the other one.
    let direction = |v: Vec3, fallback: Vec3| {
      if v.magnitude() > 1e-9 {
        v.normalize() * thrust
      } else {
        fallback
      }
    };
    let a_2 = direction(w, direction(u, Vec3::new(thrust, 0.0, 0.0)));
    let a_1 = direction(u, a_2);
    let pos_off = fraction_off(
      params.pos_eq(a_1, a_2, t_1, t_2).magnitude(),
      (params.start_pos - params.end_pos).magnitude(),
      POSITION_FLOOR,
    );
    let vel_off = fraction_off(
      params.vel_eq(a_1, a_2, t_1, t_2).magnitude(),
      (params.start_vel - params.end_vel).magnitude(),
      VELOCITY_FLOOR,
    );
    (pos_off <= BY_FLIGHT_TIME_OFF && vel_off <= BY_FLIGHT_TIME_OFF).then_some((a_1, a_2, t_1, t_2))
  }
}

/// The pieces a plan is flown in for drawing: each leg cut at turn
/// boundaries, so the path has a point at the end of every turn and one where
/// the burn changes. Each piece is an acceleration and how long to hold it.
pub(crate) fn path_pieces(a_1: &Vec3, a_2: &Vec3, t_1: f64, t_2: f64) -> Vec<(Vec3, f64)> {
  let mut pieces = Vec::new();
  let mut left_over_time = 0.;
  for (accel, duration) in [(a_1, t_1), (a_2, t_2)] {
    // Clock to advance through everything.
    let mut time = 0.0;

    while approx::relative_ne!(time - duration, 0.0, epsilon = 1e-4) && time < duration {
      // Time step to use at the current acceleration.
      // By default is the time for a turn `DELTA_TIME_F64` but when we don't
      // have enough time left in this acceleration period, we reduce it.
      let mut step: f64 = DELTA_TIME_F64;

      // If we have left over time from the last acceleration period, use that up first to keep us
      // on DELTA_TIME boundaries.
      if left_over_time > 0. {
        step = left_over_time;
        left_over_time = 0.;
      }
      // If we don't have enough time left in this acceleration period, reduce the time step.
      // Save the rest of the time in left_over_time so that we are always having an ending on a DELTA_TIME boundary.
      if time + step > duration {
        step = duration - time;
        left_over_time = (DELTA_TIME_F64 - step).max(0.);
      }
      pieces.push((*accel, step));
      time += step;
    }
  }
  pieces
}

/// Fly a plan and report where it goes and how fast it ends up.
///
/// Free of the solver's own frame, so a plan worked out somewhere convenient
/// can be replayed from where the ship really is. Accelerations and durations
/// do not care about the frame; a path drawn on the screen does.
fn build_path_from(start_pos: Vec3, start_vel: Vec3, a_1: &Vec3, a_2: &Vec3, t_1: f64, t_2: f64) -> (Vec<Vec3>, Vec3) {
  // Every path starts with the starting position
  let mut path = vec![start_pos];
  let mut vel = start_vel;
  let mut pos = start_pos;
  for (accel, step) in path_pieces(a_1, a_2, t_1, t_2) {
    let new_pos = pos + vel * step + accel * step * step / 2.0;
    let new_vel = vel + accel * step;

    debug!(
      "(compute_path)\tAccelerate from {:0.0?} at {:0.1?} m/s^2 for {:0.0?}s. New Pos: {:0.0?}, New Vel: {:0.0?}",
      pos, accel, step, new_pos, new_vel
    );

    path.push(new_pos);
    pos = new_pos;
    vel = new_vel;
  }
  (path, vel)
}

/// How far ahead the shadowing burn aims: one turn.
///
/// The game resolves on this step and re-plans, so "least range growth by the
/// end of this turn" is the honest objective. Aiming further ahead adds lead
/// that overshoots on a curving chase; aiming at where the target is now is pure
/// pursuit and gets beaten by anything crossing.
const SHADOW_HORIZON: f64 = DELTA_TIME_F64;

/// How many turns of the shadowing burn to draw. The plan itself keeps burning
/// until re-plotted; this is only what the route shows.
const SHADOW_PATH_TURNS: u32 = 5;

/// Burn flat out at where the target will be one turn from now.
///
/// For a target we cannot reach, this is the direction that lets the range grow
/// least. With `q` the gap there would be at the horizon if we did nothing, our
/// burn shortens it by `a * T^2 / 2`, and `|q - a T^2 / 2|` over `|a| = max` is
/// smallest with `a` along `q`. Closed form, so it always yields a direction --
/// the one degenerate input is already being there, which is "do not burn".
///
/// The acceleration is applied to the projection only when it is known; a
/// contact-less blip contributes its velocity alone.
#[must_use]
pub fn lead_burn(
  start_pos: Vec3, start_vel: Vec3, max_acceleration: f64, end_pos: Vec3, target_vel: Option<Vec3>,
  target_accel: Option<Vec3>,
) -> FlightPathResult {
  let horizon = SHADOW_HORIZON;
  let theirs = end_pos
    + target_vel.map_or(Vec3::zero(), |v| v * horizon)
    + target_accel.map_or(Vec3::zero(), |a| a * horizon * horizon / 2.0);
  let ours = start_pos + start_vel * horizon;
  let gap = theirs - ours;

  let accel = if gap.magnitude2() > 0.0 {
    gap.normalize() * max_acceleration
  } else {
    Vec3::zero()
  };

  // Draw a few turns of the burn so the route is visible; the plan runs on
  // until re-plotted, which is the safer failure if the navigator forgets --
  // the ship keeps chasing rather than coasting.
  let mut path = vec![start_pos];
  let mut pos = start_pos;
  let mut vel = start_vel;
  for _ in 0..SHADOW_PATH_TURNS {
    pos += vel * DELTA_TIME_F64 + accel * DELTA_TIME_F64 * DELTA_TIME_F64 / 2.0;
    vel += accel * DELTA_TIME_F64;
    path.push(pos);
  }

  FlightPathResult {
    path,
    end_velocity: vel,
    plan: FlightPlan::new((accel, DEFAULT_ACCEL_DURATION).into(), None),
    mode: PathMode::Shadow,
  }
}

/// How far off an answer is, as a fraction of the change it was asked to
/// make, with a floor under the denominator.
///
/// Without the floor a course that asks for no change in one of the two --
/// a rendezvous with a ship flying alongside, or a burn that ends where it
/// began -- divides by zero, and the perfect answer scores as infinitely
/// wrong. With it, such an answer is judged against the floor instead, so it
/// has to be right in absolute terms: a centimetre, or a centimetre a second.
fn fraction_off(residual: f64, asked_for: f64, floor: f64) -> f64 {
  residual / asked_for.max(floor)
}

/// Plot a course to a target, always producing a plan.
///
/// Walks the ladder described on [`PathMode`]: a full rendezvous if one exists,
/// otherwise a burn through the target's projected position, otherwise the burn
/// that keeps the range growing least. The last rung is closed form, so this
/// cannot fail for any target that exists.
///
/// No feasibility check is made up front. Whether a rendezvous exists depends
/// on the relative acceleration along the line of sight *and* the closing
/// velocity, and any cheap test gets some geometry wrong -- a target burning
/// hard *toward* you is trivially catchable. The solver is the test.
#[must_use]
pub fn plot_course(
  start_pos: Vec3, start_vel: Vec3, max_acceleration: f64, end_pos: Vec3, end_vel: Vec3, target_vel: Option<Vec3>,
  target_accel: Option<Vec3>,
) -> FlightPathResult {
  // Solve the manoeuvre in its own frame: starting at the origin, and at
  // rest relative to the target. Neither changes the answer -- accelerations
  // and durations do not care where the origin is or how fast the whole
  // picture is drifting -- but both change the arithmetic enormously.
  //
  // A fight beside a moon is 600,000 km from the system's origin and carries
  // the moon's 11.5 km/s around it, so the 4,000 km that actually matters is
  // a small difference between large numbers, and the solver's tolerance is
  // absolute: it could never drive those residuals down far enough and gave
  // up on rendezvous that were trivially flyable. In its own frame every
  // number is the size of the manoeuvre.
  let frame_vel = target_vel.unwrap_or_else(Vec3::zero);
  let mut result = plot_course_in_frame(
    start_vel - frame_vel,
    max_acceleration,
    end_pos - start_pos,
    end_vel - frame_vel,
    target_vel.map(|_| Vec3::zero()),
    target_accel,
  );

  // Fly the plan again from where the ship really is, so the path on the
  // screen and the velocity it ends at are in the world's frame.
  let (first, second) = (result.plan.first(), result.plan.second());
  let (a_2, t_2) = second.as_ref().map_or((Vec3::zero(), 0), |pair| (pair.0, pair.1));
  #[allow(clippy::cast_precision_loss)]
  let (path, end_velocity) = build_path_from(start_pos, start_vel, &first.0, &a_2, first.1 as f64, t_2 as f64);
  result.path = path;
  result.end_velocity = end_velocity;
  result
}

/// One course to plot, in the manoeuvre's own frame (we start at the origin):
/// what [`plot_course`] solves, kept so the solver can be measured on the
/// problems real games pose.
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct CourseProblem {
  #[serde_as(as = "Vec3asVec")]
  pub start_vel: Vec3,
  pub max_acceleration: f64,
  #[serde_as(as = "Vec3asVec")]
  pub end_pos: Vec3,
  #[serde_as(as = "Vec3asVec")]
  pub end_vel: Vec3,
  #[serde_as(as = "Option<Vec3asVec>")]
  pub target_vel: Option<Vec3>,
  #[serde_as(as = "Option<Vec3asVec>")]
  pub target_accel: Option<Vec3>,
}

/// Every course plotted since the last [`take_corpus`], when built with the
/// `solver_corpus` feature.
#[cfg(feature = "solver_corpus")]
static CORPUS: std::sync::Mutex<Vec<CourseProblem>> = std::sync::Mutex::new(Vec::new());

/// The courses plotted since the last call, and forget them.
///
/// # Panics
/// Panics if the corpus lock is poisoned.
#[cfg(feature = "solver_corpus")]
pub fn take_corpus() -> Vec<CourseProblem> {
  std::mem::take(&mut *CORPUS.lock().unwrap())
}

/// Plot one course in its own frame, as [`plot_course`] does after moving
/// into it.
#[must_use]
pub fn solve_course(problem: &CourseProblem) -> FlightPathResult {
  plot_course_in_frame(
    problem.start_vel,
    problem.max_acceleration,
    problem.end_pos,
    problem.end_vel,
    problem.target_vel,
    problem.target_accel,
  )
}

fn plot_course_in_frame(
  start_vel: Vec3, max_acceleration: f64, end_pos: Vec3, end_vel: Vec3, target_vel: Option<Vec3>,
  target_accel: Option<Vec3>,
) -> FlightPathResult {
  #[cfg(feature = "solver_corpus")]
  CORPUS.lock().unwrap().push(CourseProblem {
    start_vel,
    max_acceleration,
    end_pos,
    end_vel,
    target_vel,
    target_accel,
  });
  let start_pos = Vec3::zero();
  let rendezvous = FlightParams::new(
    start_pos,
    end_pos,
    start_vel,
    end_vel,
    target_vel,
    target_accel,
    max_acceleration,
  );
  if let Ok(plan) = rendezvous.compute_flight_path() {
    return plan;
  }
  info!("(plot_course) No rendezvous; trying a pass-through.");

  let pass_through = TargetParams::new(
    start_pos,
    end_pos,
    start_vel,
    target_vel.unwrap_or_else(Vec3::zero),
    target_accel.unwrap_or_else(Vec3::zero),
    max_acceleration,
  );
  if let Some(mut plan) = pass_through.compute_target_path() {
    plan.mode = PathMode::Pursuit;
    return plan;
  }
  info!("(plot_course) No pass-through either; shadowing.");

  lead_burn(start_pos, start_vel, max_acceleration, end_pos, target_vel, target_accel)
}

#[derive(Clone, Debug)]
pub struct TargetParams {
  pub start_pos: Vec3,
  pub end_pos: Vec3,
  pub start_vel: Vec3,
  pub target_vel: Vec3,
  pub target_accel: Vec3,
  pub max_acceleration: f64,
}

impl TargetParams {
  pub fn new(
    start_pos: Vec3, end_pos: Vec3, start_vel: Vec3, target_vel: Vec3, target_accel: Vec3, max_acceleration: f64,
  ) -> Self {
    TargetParams {
      start_pos,
      end_pos,
      start_vel,
      target_vel,
      target_accel,
      max_acceleration,
    }
  }

  /// How far a flight of `t` from the start falls short of the target.
  ///
  /// # Arguments
  /// * `t` - The flight time, in seconds.
  ///
  /// # Returns
  /// The displacement the burn has to make beyond coasting, and how much of
  /// its length a burn at full thrust cannot cover in the time, in metres.
  /// Nought or less when the target can be reached.
  fn shortfall(&self, t: f64) -> (Vec3, f64) {
    let gap = self.end_pos - self.start_pos + (self.target_vel - self.start_vel) * t + self.target_accel * t * t / 2.0;
    (gap, gap.magnitude() - self.max_acceleration * t * t / 2.0)
  }

  /// The flight times at which the target stops coming into reach, or stops
  /// going out of it.
  ///
  /// The target is in reach while the square of the displacement to make is no
  /// more than the square of what full thrust covers. The difference of the two
  /// is a quartic in the flight time, so its slope is a cubic, and the slope's
  /// own slope a quadratic.
  ///
  /// # Arguments
  /// * `limit` - The longest flight to consider, in seconds.
  ///
  /// # Returns
  /// Up to three times between nought and `limit`, earliest first. Between
  /// two neighbours the target comes into reach or goes out of it at most once.
  fn turning_points(&self, limit: f64) -> Vec<f64> {
    let gap = self.end_pos - self.start_pos;
    let vel = self.target_vel - self.start_vel;
    let accel = self.target_accel;
    let c_0 = 2.0 * gap.dot(vel);
    let c_1 = 2.0 * (vel.dot(vel) + gap.dot(accel));
    let c_2 = 3.0 * vel.dot(accel);
    let c_3 = accel.dot(accel) - self.max_acceleration.powi(2);
    let slope = |t: f64| c_0 + t * (c_1 + t * (c_2 + t * c_3));

    let mut edges = vec![0.0];
    edges.extend(
      quadratic_roots(3.0 * c_3, 2.0 * c_2, c_1)
        .into_iter()
        .flatten()
        .filter(|t| *t > 0.0 && *t < limit),
    );
    edges.push(limit);
    edges.sort_by(f64::total_cmp);
    edges
      .iter()
      .zip(edges.iter().skip(1))
      .filter(|(from, to)| (slope(**from) > 0.0) != (slope(**to) > 0.0))
      .map(|(from, to)| {
        let rising = slope(*to) > 0.0;
        halve(*from, *to, |t| (slope(t) > 0.0) == rising)
      })
      .collect()
  }

  /// Finds the earliest single burn at full thrust that crosses the target.
  ///
  /// For any one flight time the burn that gets there is known outright, so
  /// this only has to find the first time at which it needs no more than full
  /// thrust. A missile flying past fast may have its target in reach for only
  /// a moment, so the times tried are the ones where the target is nearest to
  /// being in reach, and none can be stepped over.
  ///
  /// It works in the difference between the two courses, so a speed both
  /// ships share, however high, makes no difference to the answer.
  ///
  /// # Arguments
  /// * `limit` - The longest flight to consider, in seconds.
  ///
  /// # Returns
  /// The acceleration, in m/s², and how long it is held, in seconds. `None`
  /// if the target is out of reach within `limit`.
  fn earliest_burn(&self, limit: f64) -> Option<(Vec3, f64)> {
    if self.max_acceleration <= 0.0 {
      return None;
    }
    let in_reach = |t: f64| self.shortfall(t).1 <= 0.0;
    let mut short = 0.0;
    for t in self.turning_points(limit).into_iter().chain([limit]) {
      if in_reach(t) {
        let reached = halve(short, t, in_reach);
        let (gap, _) = self.shortfall(reached);
        return (gap.magnitude2() > 0.0).then(|| (gap.normalize() * self.max_acceleration, reached));
      }
      short = t;
    }
    None
  }

  /// Builds the path of one burn, turn by turn.
  ///
  /// # Arguments
  /// * `accel` - The acceleration, in m/s².
  /// * `duration` - How long it is held, in seconds.
  ///
  /// # Returns
  /// The position at the start, at the end of each turn and at the end.
  fn build_path(&self, accel: Vec3, duration: f64) -> Vec<Vec3> {
    let mut path = vec![self.start_pos];
    let mut vel = self.start_vel;
    let mut pos = self.start_pos;
    let mut time = 0.0;
    while time < duration {
      let delta = DELTA_TIME_F64.min(duration - time);
      pos += vel * delta + accel * delta * delta / 2.0;
      vel += accel * delta;
      path.push(pos);
      time += delta;
    }
    path
  }

  /// Finds the burn that crosses the target soonest, at whatever speed that
  /// takes.
  ///
  /// A target that can be reached this turn where she is now is taken there:
  /// missiles move before ships, so she has not moved yet. Any other is led by
  /// her velocity and acceleration.
  ///
  /// # Returns
  /// The acceleration, in m/s², and how long it is held, in seconds: both
  /// nought if the target is already within [`IMPACT_DISTANCE`]. `None` if
  /// she cannot be reached.
  fn burn(&self) -> Option<(Vec3, f64)> {
    if (self.start_pos - self.end_pos).magnitude() < IMPACT_DISTANCE {
      return Some((Vec3::zero(), 0.0));
    }
    let where_she_is = TargetParams {
      target_vel: Vec3::zero(),
      target_accel: Vec3::zero(),
      ..self.clone()
    };
    where_she_is
      .earliest_burn(DELTA_TIME_F64)
      .or_else(|| self.earliest_burn(SCAN_LAST))
  }

  /// Plans the burn that crosses the target soonest, without the path it
  /// follows.
  ///
  /// # Returns
  /// The plan, one burn held for a whole number of seconds: for none at all if
  /// the target is already within [`IMPACT_DISTANCE`]. `None` if she cannot be
  /// reached.
  #[must_use]
  pub fn target_plan(&self) -> Option<FlightPlan> {
    self.burn().map(|(accel, duration)| one_burn(accel, duration))
  }

  /// Plots the course that crosses the target soonest, at whatever speed that
  /// takes.
  ///
  /// # Returns
  /// The course, with the plan [`target_plan`](Self::target_plan) gives.
  /// `None` if the target cannot be reached.
  #[must_use]
  pub fn compute_target_path(&self) -> Option<FlightPathResult> {
    let (accel, duration) = self.burn()?;
    let path = if duration > 0.0 {
      self.build_path(accel, duration)
    } else {
      vec![self.start_pos, self.end_pos]
    };
    Some(FlightPathResult {
      path,
      end_velocity: self.start_vel + accel * duration,
      plan: one_burn(accel, duration),
      mode: PathMode::Pursuit,
    })
  }
}

/// A plan of one burn, held to the nearest second.
///
/// # Arguments
/// * `accel` - The acceleration, in m/s².
/// * `duration` - How long it is held, in seconds, from nought to [`SCAN_LAST`].
///
/// # Returns
/// The plan.
fn one_burn(accel: Vec3, duration: f64) -> FlightPlan {
  #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
  let whole_seconds = duration.round() as u64;
  FlightPlan::new((accel, whole_seconds).into(), None)
}

/// Finds where a condition starts to hold, by halving.
///
/// # Arguments
/// * `before` - A time at which it does not hold.
/// * `after` - A later time at which it does.
/// * `holds` - The condition, which changes once between the two.
///
/// # Returns
/// The earliest time at which it holds, to the limit of the arithmetic.
fn halve(mut before: f64, mut after: f64, holds: impl Fn(f64) -> bool) -> f64 {
  for _ in 0..BISECTIONS {
    let mid = f64::midpoint(before, after);
    if holds(mid) {
      after = mid;
    } else {
      before = mid;
    }
  }
  after
}

/// Solves `a t² + b t + c = 0`.
///
/// # Arguments
/// * `a`, `b`, `c` - The coefficients. `a` may be nought.
///
/// # Returns
/// The real roots, in no particular order. A root that does not exist is
/// `None`, or not finite.
fn quadratic_roots(a: f64, b: f64, c: f64) -> [Option<f64>; 2] {
  let discriminant = b * b - 4.0 * a * c;
  if discriminant < 0.0 {
    return [None, None];
  }
  // Adding two numbers of the same sign keeps the smaller root accurate, and
  // the only one there is when `a` is nought.
  let q = -0.5 * (b + discriminant.sqrt().copysign(b));
  if q == 0.0 {
    return [Some(0.0), None];
  }
  [Some(c / q), Some(q / a)]
}

#[cfg(test)]
mod tests {
  use super::super::entity::{DELTA_TIME, G};
  use super::*;
  use cgmath::assert_relative_eq;
  use rand::rngs::SmallRng;
  use rand::{Rng, SeedableRng};

  /// Every course arrives, and one worked out afresh in a frame moving at the
  /// speed both ships share is the same course.
  #[test]
  fn a_missile_course_arrives_however_fast_both_ships_go() {
    let max = 10.0 * G;
    let mut rng = SmallRng::seed_from_u64(0);
    let mut any = |size: f64| {
      Vec3::new(
        rng.gen_range(-size..size),
        rng.gen_range(-size..size),
        rng.gen_range(-size..size),
      )
    };
    for speed in [0.0, 2.0e4, 8.0e4, 2.0e5] {
      for distance in [1.0e6, 1.0e7, 1.0e8] {
        for _ in 0..200 {
          let (start, gap, shared, relative, target_accel) =
            (any(1.0e9), any(distance), any(speed + 1.0), any(4.0e4), any(3.0 * G));
          let course = |shared: Vec3| {
            let params = TargetParams::new(start, start + gap, shared, shared + relative, target_accel, max);
            params.earliest_burn(SCAN_LAST).expect("a missile out-thrusts her")
          };
          let (accel, t) = course(shared);
          let target = gap + relative * t + target_accel * t * t / 2.0;
          assert!((accel.magnitude() - max).abs() < 1e-6);
          let miss = (target - accel * t * t / 2.0).magnitude();
          assert!(miss < 1.0, "missed by {miss} m after {t} s");
          let (_, at_rest) = course(Vec3::zero());
          assert!((t - at_rest).abs() < 0.01, "{t} s, or {at_rest} s at rest");
        }
      }
    }
  }

  /// A missile flying past at 60 km/s has its target in reach for a moment
  /// only, whether she stands still or burns.
  #[test]
  fn a_missile_does_not_miss_its_chance_as_it_flies_past() {
    let burning = Vec3::new(0.0, -2.0 * G, 0.0);
    for target_accel in [Vec3::zero(), burning] {
      let params = TargetParams::new(
        Vec3::zero(),
        Vec3::new(1.0e6, 13_000.0, 0.0),
        Vec3::new(6.0e4, 0.0, 0.0),
        Vec3::zero(),
        target_accel,
        10.0 * G,
      );
      let (_, t) = params.earliest_burn(SCAN_LAST).expect("she is in reach");
      assert!((16.0..18.0).contains(&t), "{t} s");
      let plan = params.target_plan().expect("she is in reach");
      assert!(plan.first().1 < 18, "{plan:?}");
    }
  }

  /// No flight time earlier than the answer reaches the target, on courses
  /// aimed close enough to fly past her.
  #[test]
  fn a_missile_course_is_the_earliest() {
    let mut rng = SmallRng::seed_from_u64(1);
    let mut found = 0;
    for _ in 0..500 {
      let mut any = |size: f64| Vec3::new(rng.gen_range(-size..size), rng.gen_range(-size..size), 0.0);
      let (gap, aside, target_accel) = (any(5.0e6), any(3.0e5), any(3.0 * G));
      let closing = (gap + aside).normalize() * 8.0e4;
      let params = TargetParams::new(Vec3::zero(), gap, closing, Vec3::zero(), target_accel, 10.0 * G);
      let (_, t) = params.earliest_burn(SCAN_LAST).expect("a missile out-thrusts her");
      found += u32::from(t < DELTA_TIME_F64);
      let steps = 2_000;
      let earlier = (1..steps)
        .map(|step| t * 0.999 * f64::from(step) / f64::from(steps))
        .find(|t| params.shortfall(*t).1 <= 0.0);
      assert!(earlier.is_none(), "{earlier:?} s is earlier than {t} s");
    }
    assert!(found > 50, "only {found} were in reach this turn");
  }

  /// Two ships flying side by side at 80 km/s, 500 km apart: a missile between
  /// them needs no more than it would if both were standing still.
  #[test]
  fn a_missile_reaches_a_ship_alongside_at_high_speed_in_one_turn() {
    let shared = Vec3::new(5.0e4, -6.0e4, 1.0e4);
    let gap = Vec3::new(3.0e5, 4.0e5, 0.0);
    let params = TargetParams::new(Vec3::zero(), gap, shared, shared, Vec3::zero(), 10.0 * G);
    let course = params.compute_target_path().expect("a course");
    assert!(course.plan.first().1 < DELTA_TIME, "{:?}", course.plan);
  }

  #[test]
  fn there_is_no_course_to_a_target_that_out_accelerates_a_missile() {
    let away = Vec3::new(1.0, 0.0, 0.0);
    let params = TargetParams::new(
      Vec3::zero(),
      away * 1.0e8,
      Vec3::zero(),
      Vec3::zero(),
      away * 11.0 * G,
      10.0 * G,
    );
    assert!(params.compute_target_path().is_none());
    let no_thrust = TargetParams {
      max_acceleration: 0.0,
      ..params
    };
    assert!(no_thrust.compute_target_path().is_none());
  }

  /// The shadowing burn points at where the target will be, not where it is.
  #[test]
  fn lead_burn_aims_at_the_projected_gap() {
    // Dead ahead on x, sliding sideways on y. Aiming at where it *is* would be
    // pure +x; the lead pulls the burn toward +y, exactly along the gap.
    let result = lead_burn(
      Vec3::zero(),
      Vec3::zero(),
      20.0,
      Vec3::new(1.0e6, 0.0, 0.0),
      Some(Vec3::new(0.0, 500.0, 0.0)),
      None,
    );
    let a = result.plan.first().0;
    assert_relative_eq!(a.magnitude(), 20.0, epsilon = 1e-9);
    assert!(a.x > 0.0 && a.y > 0.0, "should lead the target: {a:?}");
    let gap = Vec3::new(1.0e6, 500.0 * DELTA_TIME_F64, 0.0).normalize();
    assert_relative_eq!(a.normalize().dot(gap), 1.0, epsilon = 1e-9);
    assert_eq!(result.mode, PathMode::Shadow);
  }

  /// Already there: nothing to aim at, so no burn rather than a NaN direction.
  #[test]
  fn lead_burn_at_the_target_does_not_burn() {
    let r = lead_burn(Vec3::zero(), Vec3::zero(), 20.0, Vec3::zero(), None, None);
    assert_eq!(r.plan.first().0, Vec3::zero());
  }

  /// A target it can reach gets the full rendezvous, exactly as before.
  #[test_log::test]
  fn plot_course_intercepts_when_it_can() {
    let r = plot_course(
      Vec3::zero(),
      Vec3::zero(),
      4.0 * G,
      Vec3::new(1.0e7, 0.0, 0.0),
      Vec3::zero(),
      Some(Vec3::zero()),
      None,
    );
    assert_eq!(r.mode, PathMode::Intercept);
  }

  /// Two ships flying in formation around a gas giant: 4,000 km apart, both
  /// carrying the moon's 11.5 km/s orbital velocity. Nothing about this is
  /// hard -- the relative velocity is zero -- but the shared velocity is
  /// three orders of magnitude larger than anything else in the problem.
  #[test_log::test]
  fn plot_course_intercepts_a_ship_flying_alongside() {
    let orbit = Vec3::new(0.0, 0.0, 11_553.0);
    let r = plot_course(
      Vec3::new(6.0e8, 2.2e7, 0.0),
      orbit,
      6.0 * G,
      Vec3::new(6.0e8, 1.8e7, 0.0),
      orbit,
      Some(orbit),
      None,
    );
    assert_eq!(
      r.mode,
      PathMode::Intercept,
      "a ship 4,000 km away at matched velocity is a rendezvous"
    );
  }

  /// A rendezvous out at a planet, far from the system's origin.
  ///
  /// The same manoeuvre as the test above in every way that matters -- 4,000
  /// km, nothing moving relative to anything -- but plotted 600,000 km from
  /// the origin, where it used to come back as a pass-through because the
  /// solver's absolute tolerance could not be met by numbers that size.
  #[test_log::test]
  fn plot_course_intercepts_far_from_the_origin() {
    let r = plot_course(
      Vec3::new(6.0e8, 2.8e7, 0.0),
      Vec3::zero(),
      6.0 * G,
      Vec3::new(6.0e8, 1.8e7, 0.0),
      Vec3::zero(),
      Some(Vec3::zero()),
      None,
    );
    assert_eq!(r.mode, PathMode::Intercept, "distance from the origin is not difficulty");

    // And the path is still in the world's frame, not the solver's.
    let first = r.path.first().expect("a path");
    assert_relative_eq!(first.x, 6.0e8, epsilon = 1.0);
    assert_relative_eq!(first.y, 2.8e7, epsilon = 1.0);
    // Arrival is within a few km of the target over a 10,000 km burn: the
    // plan's durations go out as whole seconds, and a second of a 6G burn is
    // 350 m/s, so the replayed path lands slightly off the solved one.
    let last = r.path.last().expect("a path");
    assert_relative_eq!(last.x, 6.0e8, epsilon = 2.0e4);
    assert_relative_eq!(last.y, 1.8e7, epsilon = 2.0e4);
  }

  /// A target that out-accelerates us and is already receding has no root for
  /// either solver -- and still gets a plan, pointed the right way at full burn.
  /// This is the case that used to come back as an error every time.
  #[test_log::test]
  fn plot_course_shadows_what_it_cannot_catch() {
    let receding = Vec3::new(30_000.0, 0.0, 0.0);
    let r = plot_course(
      Vec3::zero(),
      Vec3::zero(),
      2.0 * G,
      Vec3::new(2.0e7, 0.0, 0.0),
      receding,
      Some(receding),
      Some(Vec3::new(6.0 * G, 0.0, 0.0)),
    );
    assert_eq!(r.mode, PathMode::Shadow, "neither solver should find a root here");
    let a = r.plan.first().0;
    assert!(a.x > 0.0, "should still chase: {a:?}");
    assert_relative_eq!(a.magnitude(), 2.0 * G, epsilon = 1e-6);
  }

  fn pos_error(_start: &Vec3, end: &Vec3, result: &Vec3) -> f64 {
    (end - result).magnitude() / end.magnitude()
  }

  fn vel_error(start: &Vec3, end: &Vec3, result: &Vec3) -> f64 {
    // Velocity error we take as a fraction of the larger of the start or end velocity.
    let bigger = if start.magnitude() > end.magnitude() {
      start.magnitude()
    } else {
      end.magnitude()
    };

    (result - end).magnitude() / bigger
  }

  #[test_log::test]
  fn test_compute_flight_path() {
    let params = FlightParams::new(
      Vec3 {
        x: -2e7,
        y: 1e6,
        z: 1.5e7,
      },
      Vec3 {
        x: 1e7,
        y: -2e6,
        z: -2.0e7,
      },
      Vec3 {
        x: 500.0,
        y: 0.0,
        z: 0.0,
      },
      Vec3 {
        x: 500.0,
        y: 0.0,
        z: 100.0,
      },
      None,
      None,
      4.0 * G,
    );

    let plan = params.compute_flight_path().unwrap();

    info!("Start Pos: {:?}\tEnd Pos: {:?}", params.start_pos, params.end_pos);
    info!("Start Vel: {:?}\tEnd Vel: {:?}", params.start_vel, params.end_vel);
    info!("Path: {:?}\nVel{:?}", plan.path, plan.end_velocity);

    let v_error = vel_error(&params.start_vel, &params.end_vel, &plan.end_velocity);
    let p_error = pos_error(&params.start_pos, &params.end_pos, plan.path.last().unwrap());
    info!("Vel Error: {}\nPos Error: {}", v_error, p_error);
    // Add assertions here to validate the computed flight path and velocity
    assert_eq!(plan.path.len(), 8);
    assert!(p_error < 0.01, "Position error is {p_error} > 0.01");
    assert!(v_error < 0.001);
  }

  #[test_log::test]
  fn test_compute_flight_path_with_null_target_velocity() {
    let params = FlightParams::new(
      Vec3 {
        x: -2e7,
        y: 1e6,
        z: 1.5e7,
      },
      Vec3 {
        x: 1e7,
        y: -2e6,
        z: -2.0e7,
      },
      Vec3 {
        x: 500.0,
        y: 0.0,
        z: 0.0,
      },
      Vec3 {
        x: 500.0,
        y: 0.0,
        z: 100.0,
      },
      Some(Vec3 { x: 0.0, y: 0.0, z: 0.0 }),
      Some(Vec3 { x: 0.0, y: 0.0, z: 0.0 }),
      4.0 * G,
    );

    let plan = params.compute_flight_path().unwrap();

    info!("Start Pos: {:?}\nEnd Pos: {:?}", params.start_pos, params.end_pos);
    info!("Start Vel: {:?}\nEnd Vel: {:?}", params.start_vel, params.end_vel);
    info!("Path: {:?}\nVel{:?}", plan.path, plan.end_velocity);

    let v_error = vel_error(&params.start_vel, &params.end_vel, &plan.end_velocity);
    let p_error = pos_error(&params.start_pos, &params.end_pos, plan.path.last().unwrap());
    info!("Vel Error: {}\nPos Error: {}", v_error, p_error);

    // Add assertions here to validate the computed flight path and velocity
    // Note asserting the path length in this case is kind of weak as we just had
    // to see what value made sense.  The other two tests are more meaningful.
    assert_eq!(plan.path.len(), 8);
    assert!(p_error < 0.01, "Position error is {p_error} > 0.01");
    assert!(v_error < 0.001);
  }

  // This test tests a flight path where the first acceleration is less than a round (DELTA_TIME) so the second
  // acceleration is partially applied in each round.
  #[test_log::test]
  fn test_compute_flight_short_first_accel() {
    const MAX_ACCEL: f64 = 6.0 * G;
    let params = FlightParams::new(
      Vec3 {
        x: 7_000_000.0,
        y: -7_000_000.0,
        z: 7_000_000.0,
      },
      Vec3 {
        x: 145_738.5,
        y: 39_021_470.2,
        z: 145_738.5,
      },
      Vec3 { x: 0.0, y: 0.0, z: 0.0 },
      Vec3 { x: 0.0, y: 0.0, z: 0.0 },
      None,
      None,
      MAX_ACCEL,
    );

    let plan = params.compute_flight_path().unwrap();

    info!("Start Pos: {:?}\nEnd Pos: {:?}", params.start_pos, params.end_pos);
    info!("Start Vel: {:?}\nEnd Vel: {:?}", params.start_vel, params.end_vel);
    info!("Path: {:?}\nVel{:?}", plan.path, plan.end_velocity);
    // Use standard physics acceleration equation for a path that full accelerates and then full
    // decelerates to find how long the path should be. (distance = at^2)
    // t = 2*sqrt(distance / a) = 2* sqrt ((start_pos - end_pos).magnitude() / (6.0*G))
    // expected_len = CEIL(t/DELTA_TIME);
    // But we need the start position as well so
    // expected_len = CEIL(t/DELTA_TIME)+2;
    // And one extra for the turn-around datapoint
    // expected_len = CEIL(t/DELTA_TIME)+3;

    let t = 2.0 * ((params.start_pos - params.end_pos).magnitude() / MAX_ACCEL).sqrt();

    #[allow(clippy::cast_sign_loss)]
    #[allow(clippy::cast_possible_truncation)]
    let expected_len = (t / DELTA_TIME_F64).floor() as usize + 3;

    info!(" distance: {}", (params.start_pos - params.end_pos).magnitude());
    info!("Expected len: {}", expected_len);
    info!(" Actual plan: {:?}", plan.plan);

    assert_eq!(plan.path.len(), expected_len);
    assert_relative_eq!(plan.end_velocity, Vec3::zero(), epsilon = 1e-5);
    let p_error = pos_error(&params.start_pos, &params.end_pos, plan.path.last().unwrap());

    assert!(p_error < 0.01, "Position error is {p_error} > 0.01");
  }

  #[test_log::test]
  fn test_fast_velocity_compute() {
    let params = FlightParams::new(
      Vec3 { x: 0.0, y: 0.0, z: 0.0 },
      Vec3 {
        x: -1e6,
        y: 0.0,
        z: 0.0,
      },
      Vec3 { x: 1e4, y: 0.0, z: 0.0 },
      Vec3 { x: 1e2, y: 0.0, z: 0.0 },
      None,
      None,
      //max_acceleration: 4.0 * G,
      40.0,
    );

    let plan = params.compute_flight_path().unwrap();

    info!("Start Pos: {:?}\nEnd Pos: {:?}", params.start_pos, params.end_pos);
    info!("Start Vel: {:?}\nEnd Vel: {:?}", params.start_vel, params.end_vel);
    info!("Path: {:?}\nVel{:?}", plan.path, plan.end_velocity);

    let v_error = vel_error(&params.start_vel, &params.end_vel, &plan.end_velocity);
    let p_error = pos_error(&params.start_pos, &params.end_pos, plan.path.last().unwrap());

    info!("Vel Error: {}\nPos Error: {}", v_error, p_error);

    assert!(p_error < 0.03);
    assert!(v_error < 0.01);
  }

  #[test_log::test]
  fn test_compute_flight_path_with_target_velocity() {
    let params = FlightParams::new(
      Vec3 {
        x: -2e7,
        y: 1e6,
        z: 1.5e7,
      },
      Vec3 {
        x: 1e7,
        y: -2e6,
        z: -2.0e7,
      },
      Vec3 {
        x: 500.0,
        y: 0.0,
        z: 0.0,
      },
      Vec3 {
        x: 500.0,
        y: 0.0,
        z: 100.0,
      },
      Some(Vec3 {
        x: -1000.0,
        y: 1000.0,
        z: -1000.0,
      }),
      None,
      6.0 * G,
    );

    let plan = params.compute_flight_path().unwrap();

    #[allow(clippy::cast_precision_loss)]
    //let full_rounds_duration = (plan.plan.duration() as f64 / DELTA_TIME_F64).ceil() * DELTA_TIME_F64;
    let full_rounds_duration = plan.plan.duration() as f64;
    let real_end_target = Vec3 {
      x: params.end_pos.x + params.target_velocity.unwrap().x * full_rounds_duration,
      y: params.end_pos.y + params.target_velocity.unwrap().y * full_rounds_duration,
      z: params.end_pos.z + params.target_velocity.unwrap().z * full_rounds_duration,
    };

    info!(
      "Start Pos: {:?}\nEnd Pos: {:?}\nReal End Pos: {:?}",
      params.start_pos, params.end_pos, real_end_target
    );
    info!("Start Vel: {:?}\nEnd Vel: {:?}", params.start_vel, params.end_vel);
    info!("Path: {:?}\nVel{:?}", plan.path, plan.end_velocity);

    let v_error = vel_error(&params.start_vel, &params.end_vel, &plan.end_velocity);
    let p_error = pos_error(&params.start_pos, &real_end_target, plan.path.last().unwrap());

    info!("Vel Error: {}\tPos Error: {}", v_error, p_error);
    // Add assertions here to validate the computed flight path and velocity
    assert_eq!(plan.path.len(), 7);
    assert!(
      p_error < 0.01,
      "Pos error is too high ({p_error}).Target position: {:0.0?}, actual position: {:0.0?}",
      real_end_target,
      plan.path.last().unwrap()
    );
    assert!(
      v_error < 0.001,
      "Target velocity: {:0.0?}, actual velocity: {:0.0?}",
      params.end_vel,
      plan.end_velocity
    );
  }

  #[test_log::test]
  fn test_compute_flight_path_with_simple_target_acceleration() {
    let params = FlightParams::new(
      Vec3 { x: 0., y: 0., z: 0. },
      Vec3 {
        x: 10000.,
        y: 0.,
        z: 0.,
      },
      Vec3 { x: 0., y: 0., z: 0. },
      Vec3 { x: 1000., y: 0., z: 0. },
      Some(Vec3 {
        x: 1000.0,
        y: 0.0,
        z: 0.0,
      }),
      Some(Vec3 {
        x: 10.0,
        y: 0.0,
        z: 0.0,
      }),
      6.0 * G,
    );

    for i in (100..=3000).step_by(100) {
      let pos = params.pos_eq(Vec3::zero(), Vec3::zero(), f64::from(i), 0.0);
      println!("t={i:0.0?} pos={pos:0.0?}");
    }

    let plan = params.compute_flight_path().unwrap();

    #[allow(clippy::cast_precision_loss)]
    let full_rounds_duration = plan.plan.duration() as f64;
    let real_end_target = Vec3 {
      x: params.end_pos.x
        + params.target_velocity.unwrap().x * full_rounds_duration
        + 0.5 * params.target_acceleration.unwrap().x * full_rounds_duration * full_rounds_duration,
      y: params.end_pos.y
        + params.target_velocity.unwrap().y * full_rounds_duration
        + 0.5 * params.target_acceleration.unwrap().y * full_rounds_duration * full_rounds_duration,
      z: params.end_pos.z
        + params.target_velocity.unwrap().z * full_rounds_duration
        + 0.5 * params.target_acceleration.unwrap().z * full_rounds_duration * full_rounds_duration,
    };

    let real_end_velocity = params.end_vel
      + Vec3 {
        x: params.target_acceleration.unwrap().x * full_rounds_duration,
        y: params.target_acceleration.unwrap().y * full_rounds_duration,
        z: params.target_acceleration.unwrap().z * full_rounds_duration,
      };

    info!(
      "Start Pos: {:?}\tEnd Pos: {:?}\tReal End Pos: {:?}",
      params.start_pos, params.end_pos, real_end_target
    );
    info!("Start Vel: {:?}\tEnd Vel: {:?}", params.start_vel, real_end_velocity);
    info!("Path: {:?}\tVel{:?}", plan.path, plan.end_velocity);

    let v_error = vel_error(&params.start_vel, &real_end_velocity, &plan.end_velocity);
    let p_error = pos_error(&params.start_pos, &real_end_target, plan.path.last().unwrap());

    info!("Vel Error: {}\tPos Error: {}", v_error, p_error);
    // Add assertions here to validate the computed flight path and velocity
    assert_eq!(plan.path.len(), 3);
    assert!(
      p_error < 0.01,
      "Pos error is too high ({p_error}).Target position: {:0.0?}, actual position: {:0.0?}",
      real_end_target,
      plan.path.last().unwrap()
    );
    assert!(
      v_error < 0.001,
      "Target velocity: {:0.0?}, actual velocity: {:0.0?}",
      real_end_velocity,
      plan.end_velocity
    );
  }

  #[test_log::test]
  fn test_compute_flight_path_with_target_acceleration() {
    let params = FlightParams::new(
      Vec3 {
        x: -2e7,
        y: 1e6,
        z: 1.5e7,
      },
      Vec3 {
        x: 1e7,
        y: -2e6,
        z: -2.0e7,
      },
      Vec3 {
        x: 500.0,
        y: 0.0,
        z: 0.0,
      },
      Vec3 {
        x: 500.0,
        y: 0.0,
        z: 100.0,
      },
      Some(Vec3 {
        x: -1000.0,
        y: 1000.0,
        z: -1000.0,
      }),
      Some(Vec3 {
        x: -20.0,
        y: 20.0,
        z: 0.0,
      }),
      6.0 * G,
    );

    let plan = params
      .compute_flight_path()
      .unwrap_or_else(|e| panic!("Unable to compute flight path: {e:?}"));

    #[allow(clippy::cast_precision_loss)]
    //let full_rounds_duration = (plan.plan.duration() as f64 / DELTA_TIME_F64).ceil() * DELTA_TIME_F64;
    let full_rounds_duration = plan.plan.duration() as f64;
    let real_end_target = Vec3 {
      x: params.end_pos.x
        + params.target_velocity.unwrap().x * full_rounds_duration
        + 0.5 * params.target_acceleration.unwrap().x * full_rounds_duration * full_rounds_duration,
      y: params.end_pos.y
        + params.target_velocity.unwrap().y * full_rounds_duration
        + 0.5 * params.target_acceleration.unwrap().y * full_rounds_duration * full_rounds_duration,
      z: params.end_pos.z
        + params.target_velocity.unwrap().z * full_rounds_duration
        + 0.5 * params.target_acceleration.unwrap().z * full_rounds_duration * full_rounds_duration,
    };

    let real_end_velocity = params.end_vel
      + Vec3 {
        x: params.target_acceleration.unwrap().x * full_rounds_duration,
        y: params.target_acceleration.unwrap().y * full_rounds_duration,
        z: params.target_acceleration.unwrap().z * full_rounds_duration,
      };

    info!(
      "Start Pos: {:?}\tEnd Pos: {:?}\nReal End Pos: {:?}",
      params.start_pos, params.end_pos, real_end_target
    );
    info!(
      "Start Vel: {:?}\tEnd Vel: {:?}\tReal End Vel: {:?}",
      params.start_vel, params.end_vel, real_end_velocity
    );
    info!("Path: {:?}\tVel{:?}", plan.path, real_end_velocity);

    let v_error = vel_error(&params.start_vel, &real_end_velocity, &plan.end_velocity);
    let p_error = pos_error(&params.start_pos, &real_end_target, plan.path.last().unwrap());

    info!("Vel Error: {}\tPos Error: {}", v_error, p_error);
    // Add assertions here to validate the computed flight path and velocity
    assert_eq!(plan.path.len(), 8);
    assert!(
      p_error < 0.01,
      "Pos error is too high ({p_error}).Target position: {:0.0?}, actual position: {:0.0?}",
      real_end_target,
      plan.path.last().unwrap()
    );
    assert!(
      v_error < 0.001,
      "Target velocity: {:0.0?}, actual velocity: {:0.0?}",
      params.end_vel,
      real_end_velocity
    );
  }

  #[test_log::test]
  fn test_compute_flight_path_zero_velocity() {
    let params = FlightParams::new(
      Vec3 {
        x: 7_000_000.0,
        y: -7_000_000.0,
        z: 7_000_000.0,
      },
      Vec3 {
        x: 7_000_000.0,
        y: -7_000_000.0,
        z: 7_000_000.0,
      },
      Vec3 {
        x: 6000.0,
        y: 6000.0,
        z: -6000.0,
      },
      Vec3 { x: 0.0, y: 0.0, z: 0.0 },
      None,
      None,
      6.0 * G,
    );

    let plan = params.compute_flight_path().unwrap();

    info!("Start Pos: {:?}\nEnd Pos: {:?}\n", params.start_pos, params.end_pos,);

    info!("Start Vel: {:?}\nEnd Vel: {:?}", params.start_vel, params.end_vel);
    info!("Path: {:?}\nVel{:?}", plan.path, plan.end_velocity);

    let v_error = vel_error(&params.start_vel, &params.end_vel, &plan.end_velocity);
    let p_error = pos_error(&params.start_pos, &params.end_pos, plan.path.last().unwrap());

    info!("Vel Error: {}\tPos Error: {}", v_error, p_error);
    // Add assertions here to validate the computed flight path and velocity
    assert_eq!(plan.path.len(), 4);
    assert!(
      p_error < 0.001,
      "Pos error is too high ({p_error}).Target position: {:0.0?}, actual position: {:0.0?}",
      params.end_pos,
      plan.path.last().unwrap()
    );
    assert!(
      v_error < 0.001,
      "Target velocity: {:0.0?}, actual velocity: {:0.0?}",
      params.end_vel,
      plan.end_velocity
    );
  }

  #[test_log::test]
  fn test_compute_flight_path_acceleration_limits() {
    let mut rng = rand::thread_rng();

    for _ in 0..100 {
      // Generate random parameters
      let start_pos = Vec3::new(rng.gen_range(-1e8..1e8), rng.gen_range(-1e8..1e8), rng.gen_range(-1e8..1e8));
      let end_pos = Vec3::new(rng.gen_range(-1e8..1e8), rng.gen_range(-1e8..1e8), rng.gen_range(-1e8..1e8));
      let start_vel = Vec3::new(rng.gen_range(-1e3..1e3), rng.gen_range(-1e3..1e3), rng.gen_range(-1e3..1e3));
      let end_vel = Vec3::new(rng.gen_range(-1e3..1e3), rng.gen_range(-1e3..1e3), rng.gen_range(-1e3..1e3));
      let max_acceleration = rng.gen_range(1.0..10.0) * G;

      let params = FlightParams::new(start_pos, end_pos, start_vel, end_vel, None, None, max_acceleration);

      let result = params.compute_flight_path().unwrap();

      // Check that the magnitudes of accelerations are within the limit
      for accel_pair in result.plan.iter() {
        assert!(
          accel_pair.in_limits(params.max_acceleration),
          "Acceleration magnitude ({}) exceeds max acceleration ({}) for params: {:?}",
          accel_pair.0.magnitude(),
          params.max_acceleration,
          params
        );
      }
    }
  }

  #[test_log::test]
  fn test_compute_flight_plan_to_current_location() {
    // Define current position and velocity
    let current_pos = Vec3::new(1_000_000.0, 2_000_000.0, 3_000_000.0);
    let current_vel = Vec3::new(100.0, 200.0, 300.0);

    // Create FlightParams
    let params = FlightParams::new(
      current_pos,
      current_pos, // Same as start_pos
      current_vel,
      current_vel, // Same as start_vel
      None,
      None,
      6.0 * G, // Using a typical max acceleration
    );

    // Compute flight path
    let result = params.compute_flight_path().unwrap();

    // Assertions
    assert_eq!(result.path.len(), 1, "Path should only have start point {:?}:", result.path);
    assert_relative_eq!(result.path[0], current_pos);
    assert_relative_eq!(result.end_velocity, current_vel);

    // Check that the flight plan has zero zero duration; acceleration could be anything.
    assert_eq!(result.plan.first().1, 0);
    if let Some(accel) = &result.plan.second() {
      assert_eq!(accel.1, 0);
    } else {
      panic!("Expecting first acceleration.")
    }

    // Additional check: ensure the plan duration is zero
    assert_eq!(result.plan.duration(), 0);
  }

  // A test that failed to compute a path successfully.  It has the following parameters
  // Start position: [910_933_835.0, 965_592_541.0, -12_291_638.0]
  // End position: [707_200_724.0, 772_000_688.0, -43.69]
  // Start velocity: [-130_149.0, -103,674.0, 7_985.0]
  // End velocity: [2_000.0, 20_000.0, 0.0]
  // Target velocity: [2_000.0, 20_000.0, 0.0]
  // Max acceleration: 58.842
  // This test is passed when the percent difference method on a valid route.
  #[test_log::test]
  fn test_compute_large_absolutes_flight_path() {
    let params = FlightParams::new(
      Vec3 {
        x: 910_933_835.0,
        y: 965_592_541.0,
        z: -12_291_638.0,
      },
      Vec3 {
        x: 707_200_724.0,
        y: 772_000_688.0,
        z: -43.69,
      },
      Vec3 {
        x: -130_149.0,
        y: -103_674.0,
        z: 7_985.0,
      },
      Vec3 {
        x: 2_000.0,
        y: 20_000.0,
        z: 0.0,
      },
      Some(Vec3 {
        x: 2_000.0,
        y: 20_000.0,
        z: 0.0,
      }),
      None,
      58.842,
    );

    // If we get a result, then the test worked!
    let Ok(result) = params.compute_flight_path() else {
      panic!("Unable to compute flight path.");
    };

    info!("Start Pos: {:?}\nEnd Pos: {:?}", params.start_pos, params.end_pos,);

    info!("Start Vel: {:?}\nEnd Vel: {:?}", params.start_vel, params.end_vel);
    info!("Path: {:?}\nVel{:?}", result.path, result.end_velocity);
  }

  // A test that failed to compute a path successfully.  It has the following parameters
  // Start position: [911_977_932.0, 1_001_160_673.0, -29_410_766.0]
  // End position: [743_210_932.0, 856_298_164.0, -25_419_761.941_245_42],
  // Start velocity: I-108793.25223699937, -66041.76215593825, -6239.6101301463295],
  // End velocity: [20005.0, 46831.0, -14122.0],
  // Target velocity: [20005.0, 46831.0, -14122.0],
  // Max acceleration: 58.842
  // This test is passed when the percent difference method on a valid route.
  #[test_log::test]
  fn test_compute_unsolved() {
    let params = FlightParams::new(
      Vec3 {
        x: 911_977_932.0,
        y: 1_001_160_673.0,
        z: -29_410_766.0,
      },
      Vec3 {
        x: 743_210_932.0,
        y: 856_298_164.0,
        z: -25_419_761.941_245_42,
      },
      Vec3 {
        x: -108_793.252_236_999_37,
        y: -66_041.762_155_938_25,
        z: -6_239.610_130_146_329_5,
      },
      Vec3 {
        x: 20005.0,
        y: 46831.0,
        z: -14122.0,
      },
      Some(Vec3 {
        x: 20005.0,
        y: 46831.0,
        z: -14122.0,
      }),
      None,
      58.842,
    );

    debug!("D_s={:?}", params.start_pos - params.end_pos);
    debug!("norm_s = {:?}", (params.start_pos - params.end_pos).normalize());
    debug!("D_v={:?}", params.start_vel - params.end_vel);
    debug!("norm_v = {:?}", (params.start_vel - params.end_vel).normalize());

    // If we get a result, then the test worked!
    let Ok(result) = params.compute_flight_path() else {
      panic!("Unable to compute flight path.");
    };

    info!("Start Pos: {:?}\nEnd Pos: {:?}", params.start_pos, params.end_pos,);

    info!("Start Vel: {:?}\nEnd Vel: {:?}", params.start_vel, params.end_vel);
    info!("Path: {:?}\nVel{:?}", result.path, result.end_velocity);
  }

  #[test_log::test]
  fn test_compute_unsolved_2() {
    let params = FlightParams::new(
      Vec3 {
        x: 1_004_140_073.916_692,
        y: 1_054_937_486.251_946_4,
        z: -17_909_755.019_433_156,
      },
      Vec3 {
        x: 730_823_285.603_130_8,
        y: 831_711_041.261_878_3,
        z: -16_268_640.810_433_429,
      },
      Vec3 {
        x: -136_013.837_557_852_88,
        y: -100_737.856_769_481_92,
        z: 8_396.003_458_726_978,
      },
      Vec3 {
        x: 16_404.521_600_000_004,
        y: 41_465.561_600_000_015,
        z: -11_297.664_000_000_002,
      },
      Some(Vec3 {
        x: 16_404.521_600_000_004,
        y: 41_465.561_600_000_015,
        z: -11_297.664_000_000_002,
      }),
      None,
      58.842,
    );

    debug!("D_s={:?}", params.start_pos - params.end_pos);
    debug!("norm_s = {:?}", (params.start_pos - params.end_pos).normalize());
    debug!("D_v={:?}", params.start_vel - params.end_vel);
    debug!("norm_v = {:?}", (params.start_vel - params.end_vel).normalize());

    // If we get a result, then the test worked!
    let Ok(result) = params.compute_flight_path() else {
      panic!("Unable to compute flight path.");
    };
    info!("Start Pos: {:?}\nEnd Pos: {:?}", params.start_pos, params.end_pos,);
    info!("Start Vel: {:?}\nEnd Vel: {:?}", params.start_vel, params.end_vel);
    info!("Path: {:?}\nVel{:?}", result.path, result.end_velocity);
  }

  // Another hard case with these parameters:
  // FlightParams {
  //   start_pos: Vector3 [1640287738.7807088, 2784954239.0147567, -346247399.6906175],
  //   end_pos: Vector3 [1991332342.53655, 3373502889.264817, -664233816.1570541],
  //   start_vel: Vector3 [109068.54522619587, 185979.0946917855, -67225.83646958838],
  //   end_vel: Vector3 [-40601.31144820167, -65405.92202694659, 71383.6073708256],
  //   target_velocity: Some(Vector3 [-40601.31144820167, -65405.92202694659, 71383.6073708256]), max_acceleration: 58.842 }
  #[test_log::test]
  fn test_compute_unsolved_3() {
    let params = FlightParams::new(
      Vec3 {
        x: 1_640_287_738.780_708_8,
        y: 2_784_954_239.014_756_7,
        z: -346_247_399.690_617_5,
      },
      Vec3 {
        x: 1_991_332_342.536_55,
        y: 3_373_502_889.264_817,
        z: -664_233_816.157_054_1,
      },
      Vec3 {
        x: 109_068.545_226_195_87,
        y: 185_979.094_691_785_5,
        z: -67_225.836_469_588_38,
      },
      Vec3 {
        x: -40_601.311_448_201_67,
        y: -65_405.922_026_946_59,
        z: 71_383.607_370_825_6,
      },
      Some(Vec3 {
        x: -40_601.311_448_201_67,
        y: -65_405.922_026_946_59,
        z: 71_383.607_370_825_6,
      }),
      None,
      58.842,
    );

    // If we get a result, then the test worked!
    let Ok(result) = params.compute_flight_path() else {
      panic!("Unable to compute flight path.");
    };
    info!("Start Pos: {:?}\nEnd Pos: {:?}", params.start_pos, params.end_pos,);
    info!("Start Vel: {:?}\nEnd Vel: {:?}", params.start_vel, params.end_vel);
    info!("Path: {:?}\nVel{:?}", result.path, result.end_velocity);
  }

  // Another test with:
  // FlightParams { start_pos: Vector3 [906717888.588974, 1015658806.334491, -28797065.3460416],
  // end_pos: Vector3 [746331550.4825101, 892271718.3666573, -26701355.966099627],
  // start_vel: Vector3 [-109143.90001247398, -57926.015143822726, -6962.14849300116],
  // end_vel: Vector3 [19299.5, 46478.9, -14828.2],
  // target_velocity: Some(Vector3 [19299.5, 46478.9, -14828.2]),
  // max_acceleration: 58.842 }
  #[test_log::test]
  fn test_compute_unsolved_4() {
    let params = FlightParams::new(
      Vec3 {
        x: 906_717_888.588_974,
        y: 1_015_658_806.334_491,
        z: -28_797_065.346_041_6,
      },
      Vec3 {
        x: 746_331_550.482_510_1,
        y: 892_271_718.366_657_3,
        z: -26_701_355.966_099_627,
      },
      Vec3 {
        x: -109_143.900_012_473_98,
        y: -57_926.015_143_822_726,
        z: -6_962.148_493_001_16,
      },
      Vec3 {
        x: 19_299.5,
        y: 46_478.9,
        z: -14_828.2,
      },
      Some(Vec3 {
        x: 19_299.5,
        y: 46_478.9,
        z: -14_828.2,
      }),
      None,
      58.842,
    );

    // If we get a result, then the test worked!
    let Ok(result) = params.compute_flight_path() else {
      panic!("Unable to compute flight path.");
    };
    info!("Start Pos: {:?}\nEnd Pos: {:?}", params.start_pos, params.end_pos,);
    info!("Start Vel: {:?}\nEnd Vel: {:?}", params.start_vel, params.end_vel);
    info!("Path: {:?}\nVel{:?}", result.path, result.end_velocity);
  }

  /// A target too far off to reach in the longest flight plotted is shadowed.
  #[test_log::test]
  fn plot_course_shadows_a_target_beyond_the_longest_flight() {
    let r = plot_course(
      Vec3::zero(),
      Vec3::zero(),
      G,
      Vec3::new(1.0e24, 0.0, 0.0),
      Vec3::zero(),
      None,
      None,
    );
    assert_eq!(r.mode, PathMode::Shadow);
  }
}
