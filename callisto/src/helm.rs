//! The helm: what the pilot asks of the navigation computer, turned into a
//! course to look at before it is assigned.
//!
//! Each order on the helm's mode slider (see [`CourseOrder`]) becomes a plan
//! and the route it flies, worked out here on the server: the target is taken
//! from the world as the pilot's sensors know it, and every course is flown
//! through the planets' gravity (see [`crate::gravity`]) so the pilot sees
//! what the ship will really do, collision included. Nothing is flown until
//! the plan is assigned.

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used, clippy::wildcard_enum_match_arm)]

use cgmath::{InnerSpace, Zero};

use crate::computer::{plot_course, FlightPathResult, PathMode};
use crate::entity::{Entities, Entity, Vec3, DELTA_TIME, DELTA_TIME_F64, G};
use crate::gravity::{
  cannot_land, field, fly_legs, fly_with, held_burn, landing_course, later, plot_course_within, Body, CourseGravity,
  Drive, Leg, OrbitOrder, Work, FIELD_FLOOR, HELD_BURN_TURNS, ROUTE_TURNS, SAFE_HEIGHT,
};
use crate::limits::{check_value, check_vector, MAX_ACCELERATION, MAX_COURSE_SECONDS, MAX_DISTANCE, MAX_SPEED};
use crate::payloads::{CourseMsg, CourseOrder, CourseTarget, CourseTargetState, PlotCourseMsg, TargetOverrides};
use crate::ship::{FlightPlan, Operation, Ship};

/// How far short of a ship a Navigate course ends unless the pilot says
/// otherwise, in metres.
pub const SHIP_STANDOFF: f64 = 10_000.0;

/// How far from a planet's centre a Navigate course to it ends unless the
/// pilot says otherwise, as a multiple of its radius: a tenth of its radius
/// above the surface.
pub const PLANET_STANDOFF: f64 = 1.1;

/// The target as the pilot's ship knows it.
struct Known {
  position: Vec3,
  velocity: Vec3,
  /// What the target is burning, where her sensors can tell.
  acceleration: Option<Vec3>,
  /// The default standoff for this kind of target.
  standoff: f64,
  /// A point does not move, so a course to it need not match its motion.
  moves: bool,
}

/// Where `target` is and how it moves, as `ship` knows it. A ship she has no
/// contact on is followed on its track, but what it is burning is unknown.
fn know(entities: &Entities, ship: &Ship, target: &CourseTarget) -> Result<Known, String> {
  match target {
    CourseTarget::Point(position) => Ok(Known {
      position: *position,
      velocity: Vec3::zero(),
      acceleration: None,
      standoff: 0.0,
      moves: false,
    }),
    // Where she can jump: arrived at rest relative to the star, so her speed
    // spoils nothing.
    CourseTarget::JumpShadow => Ok(Known {
      position: entities.jump_shadow(ship.get_position()),
      velocity: Vec3::zero(),
      acceleration: None,
      standoff: 0.0,
      moves: false,
    }),
    CourseTarget::Entity(name) if name == ship.get_name() => Err(format!("{name} cannot plot a course to herself.")),
    CourseTarget::Entity(name) => {
      if let Some(planet) = entities.planets.get(name) {
        let planet = planet.read().unwrap();
        return Ok(Known {
          position: planet.get_position(),
          velocity: planet.get_velocity(),
          // A planet's path bends round its primary, and a course to it
          // must lead that bend to arrive where the planet will be.
          acceleration: Some(planet.acceleration()).filter(|bend| bend.magnitude2() > 0.0),
          standoff: planet.radius * PLANET_STANDOFF,
          moves: true,
        });
      }
      let other = entities
        .ships
        .get(name)
        .ok_or_else(|| format!("No ship or planet called '{name}' to plot a course to."))?
        .read()
        .unwrap();
      Ok(Known {
        position: other.get_position(),
        velocity: other.get_velocity(),
        acceleration: ship.detects(&other).then(|| other.plan.burn()),
        standoff: SHIP_STANDOFF,
        moves: true,
      })
    }
  }
}

/// Check that every distance, speed and burn the pilot gave with an order is
/// one the computer can work with.
///
/// # Arguments
/// * `msg` - The order, with the target and any values set by hand.
///
/// # Errors
/// Returns a message naming the value that is past its limit.
fn check_order(msg: &PlotCourseMsg) -> Result<(), String> {
  if let Some(CourseTarget::Point(position)) = &msg.target {
    check_vector("The target's distance from the origin", *position, MAX_DISTANCE)?;
  }
  match &msg.order {
    CourseOrder::Navigate { standoff, overrides } => {
      check_value("The standoff", standoff.unwrap_or(0.0), MAX_DISTANCE)?;
      let given = |value: Option<Vec3>| value.unwrap_or_else(Vec3::zero);
      check_vector("The target's distance from the origin", given(overrides.position), MAX_DISTANCE)?;
      check_vector("The target's speed", given(overrides.velocity), MAX_SPEED)?;
      check_vector("The target's burn", given(overrides.acceleration), MAX_ACCELERATION)
    }
    CourseOrder::Toward { thrust } | CourseOrder::Away { thrust } => {
      check_value("The thrust", thrust.unwrap_or(0.0) * G, MAX_ACCELERATION)
    }
    CourseOrder::Manual { acceleration } => check_vector("The burn", *acceleration, MAX_ACCELERATION),
    CourseOrder::Orbit { altitude } => check_value("The altitude", altitude.unwrap_or(0.0), MAX_DISTANCE),
    CourseOrder::Stop | CourseOrder::Land => Ok(()),
  }
}

/// Plot the course `msg` asks for.
///
/// # Errors
/// If the ship or the target does not exist, the order needs a target and has
/// none, or the order or its course is past the limits in [`crate::limits`].
///
/// # Panics
/// If the lock on a ship or planet cannot be obtained.
pub fn plot(entities: &Entities, msg: &PlotCourseMsg) -> Result<CourseMsg, String> {
  check_order(msg)?;
  let ship = entities
    .ships
    .get(&msg.ship)
    .ok_or_else(|| format!("Cannot plot a course for unknown ship named '{}'", msg.ship))?
    .read()
    .unwrap();
  let (start, velocity) = (ship.get_position(), ship.get_velocity());
  let thrust = G * f64::from(ship.max_acceleration());
  let bodies: Vec<Body> = entities.bodies_now();
  let target = msg.target.as_ref().map(|target| know(entities, &ship, target)).transpose()?;
  let needs_target = || target.as_ref().ok_or_else(|| "This order needs a target.".to_string());
  // A held burn at the thrust asked for, or what the drive has left after
  // the pilot's evasion and help for the gunners.
  let burn = |thrust_g: Option<f64>, sign: f64, toward: &Known| {
    let spare = f64::from(ship.max_acceleration())
      - f64::from(ship.get_dodge_thrust())
      - if ship.get_assist_gunners() { 1.0 } else { 0.0 };
    let along = (toward.position - start).normalize_to(sign * thrust_g.unwrap_or(spare.max(0.0)) * G);
    held_burn(&bodies, start, velocity, along, thrust)
  };

  let mut on_orbit_after = None;
  let mut work = Work::for_one_course();
  let ((course, gravity), state) = match &msg.order {
    CourseOrder::Navigate { standoff, overrides } => {
      let (plotted, state) = navigate(
        &bodies,
        needs_target()?,
        overrides,
        *standoff,
        (start, velocity),
        thrust,
        msg.grav_comp_off,
        &mut work,
      );
      (plotted, Some(state))
    }
    CourseOrder::Toward { thrust: thrust_g } => (burn(*thrust_g, 1.0, needs_target()?), None),
    CourseOrder::Away { thrust: thrust_g } => (burn(*thrust_g, -1.0, needs_target()?), None),
    CourseOrder::Stop => (stop(entities, &bodies, start, velocity, thrust), None),
    CourseOrder::Manual { acceleration } => (held_burn(&bodies, start, velocity, *acceleration, thrust), None),
    CourseOrder::Orbit { altitude } => {
      let body = target_planet(&bodies, msg.target.as_ref(), "Orbit", "only a planet can be orbited")?;
      let order = OrbitOrder {
        body: body.name.clone(),
        altitude: altitude.unwrap_or(body.radius * (SAFE_HEIGHT - 1.0)),
      };
      let (plotted, arrives) = onto_orbit(entities, &bodies, &order, &msg.ship, start, velocity, thrust)?;
      on_orbit_after = arrives;
      (plotted, None)
    }
    CourseOrder::Land => {
      let body = target_planet(&bodies, msg.target.as_ref(), "Land", "a ship can only land on a planet")?;
      if let Some(reason) = cannot_land(body, ship.design.streamlined, thrust) {
        return Err(format!("{} cannot land: {reason}", msg.ship));
      }
      // The course brings her to a stop just above the ground, and the plan
      // ends by setting her down there.
      let (mut course, gravity) = landing_course(&bodies, body, start, velocity, thrust, &mut work);
      course.plan.push(Operation::SetDown {
        body: body.name.clone(),
      });
      ((course, gravity), None)
    }
  };

  if work.spent() {
    return Err(format!("{}'s computer can't work out so long a course.", msg.ship));
  }
  if course.plan.duration() > MAX_COURSE_SECONDS {
    return Err(format!(
      "{}'s computer finds no course there that takes less than {} days.",
      msg.ship,
      MAX_COURSE_SECONDS / 86_400
    ));
  }

  // Orbit and Land work out grav-comp for themselves, burn by burn, and a
  // stop must hold against the pull or she never stops.
  let compensated = matches!(msg.order, CourseOrder::Orbit { .. } | CourseOrder::Land | CourseOrder::Stop);
  let (course, gravity) = if msg.grav_comp_off && !compensated {
    with_grav_comp_off(entities, &course, start, velocity, thrust)
  } else {
    (course, gravity)
  };

  Ok(CourseMsg {
    ship: msg.ship.clone(),
    course,
    gravity,
    target: state,
    on_orbit_after,
  })
}

/// A Navigate course: to the target as known, or as the pilot overrode it,
/// stopping `standoff` short of it; and the target as the computer took it.
#[allow(clippy::too_many_arguments)]
fn navigate(
  bodies: &[Body], known: &Known, overrides: &TargetOverrides, standoff: Option<f64>, (start, velocity): (Vec3, Vec3),
  thrust: f64, grav_comp_off: bool, work: &mut Work,
) -> (Plotted, CourseTargetState) {
  let position = overrides.position.unwrap_or(known.position);
  let target_velocity = overrides.velocity.unwrap_or(known.velocity);
  let acceleration = overrides.acceleration.or(known.acceleration);
  let standoff = standoff.unwrap_or(known.standoff);
  let end = if standoff > 0.0 && (position - start).magnitude() > standoff {
    position - (position - start).normalize_to(standoff)
  } else {
    position
  };
  let moving = known.moves || overrides.velocity.is_some();
  // With grav-comp off the pull is not burned against, so the course is
  // planned with the whole drive, as in empty space.
  let plotted = if grav_comp_off {
    let course = plot_course(
      start,
      velocity,
      thrust,
      end,
      target_velocity,
      moving.then_some(target_velocity),
      acceleration,
    );
    (course, None)
  } else {
    plot_course_within(
      bodies,
      start,
      velocity,
      thrust,
      end,
      target_velocity,
      moving.then_some(target_velocity),
      acceleration,
      work,
    )
  };
  let state = CourseTargetState {
    position,
    velocity: target_velocity,
    acceleration,
    standoff,
  };
  (plotted, state)
}

/// The most turns a course flown with grav-comp off is drawn for.
pub const GRAV_COMP_OFF_TURNS: u32 = 30;

/// `course` flown with grav-comp off: each of its burns made with the pull
/// left to act, and then the drive idle until she is given another plan, so
/// the pull goes on bending her path once the burns are done. The path is
/// the one she will fly, among the planets as the coming turns will have
/// them, turn by turn until a few turns past her last burn: a slingshot
/// shows as the curve it is, and its end velocity as what it gained her.
fn with_grav_comp_off(
  entities: &Entities, course: &FlightPathResult, start: Vec3, velocity: Vec3, thrust: f64,
) -> Plotted {
  let plan = FlightPlan::of(
    course
      .plan
      .operations()
      .iter()
      .map(|operation| match operation {
        Operation::Burn { acceleration, seconds } => Operation::GravCompOff {
          acceleration: *acceleration,
          seconds: Some(*seconds),
        },
        other => other.clone(),
      })
      .chain(std::iter::once(Operation::drive_idle(None))),
  );
  let (path, end_velocity, gravity) = fly_turns(entities, &plan, start, velocity, thrust);
  let flown = FlightPathResult {
    path,
    end_velocity,
    plan,
    mode: course.mode,
  };
  (flown, gravity)
}

/// `plan` flown turn by turn among the planets as the coming turns will
/// have them, for drawing: the path, a point a turn; her velocity at its
/// end; and what gravity did on the way. Drawn until a turn after her last
/// burn once no body reaches her, as nothing then changes her course, and
/// for no more than [`GRAV_COMP_OFF_TURNS`].
fn fly_turns(
  entities: &Entities, plan: &FlightPlan, start: Vec3, velocity: Vec3, thrust: f64,
) -> (Vec<Vec3>, Vec3, Option<CourseGravity>) {
  let burns_end = plan.duration() / DELTA_TIME + 1;
  let mut flying = plan.clone();
  let (mut position, mut moving) = (start, velocity);
  let mut path = vec![start];
  let mut strongest: f64 = 0.0;
  let mut impact = None;
  for (turn, bodies) in (1..).zip(entities.bodies_ahead().take(GRAV_COMP_OFF_TURNS as usize)) {
    let mut legs: Vec<Leg> = flying
      .advance_time(DELTA_TIME)
      .operations()
      .iter()
      .filter_map(Leg::of)
      .collect();
    // With her plan done she holds against any pull, as she will.
    let flown_for: f64 = legs.iter().map(|leg| leg.seconds).sum();
    if flown_for < DELTA_TIME_F64 {
      legs.push(Leg {
        acceleration: Vec3::zero(),
        seconds: DELTA_TIME_F64 - flown_for,
        grav_comp_off: false,
      });
    }
    let flown = fly_legs(&bodies, position, moving, &legs, Some(thrust));
    strongest = strongest.max(flown.strongest_pull);
    (position, moving) = (flown.position, flown.velocity);
    path.push(position);
    if let Some(hit) = flown.impact {
      impact = Some(hit.body);
      break;
    }
    if turn >= burns_end.max(u64::from(HELD_BURN_TURNS))
      && field(&bodies, position, DELTA_TIME_F64).magnitude() < FIELD_FLOOR
    {
      break;
    }
  }
  let gravity = (strongest >= FIELD_FLOOR || impact.is_some()).then(|| CourseGravity {
    strongest_pull: strongest / G,
    planned_thrust: thrust / G,
    thrust: thrust / G,
    impact,
  });
  (path, moving, gravity)
}

/// The quickest stop: one burn straight against her motion, with all her
/// drive can spare once it holds her against the pull where she is, for just
/// as long as it takes to bring her to rest. Rest is relative to the system,
/// and so to its star, which is what a jump is measured against. She does not
/// come back to where she was: that is Navigate to a point.
fn stop(entities: &Entities, bodies: &[Body], start: Vec3, velocity: Vec3, thrust: f64) -> Plotted {
  let speed = velocity.magnitude();
  // Holding against the pull comes first; a drive that cannot do even that
  // still brakes with a tenth of itself.
  let spare = (thrust - field(bodies, start, 0.0).magnitude()).max(thrust / 10.0);
  let plan = if speed < 0.5 || spare <= 0.0 {
    FlightPlan::of([])
  } else {
    // Whole seconds, so the burn is eased to end exactly at rest.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let seconds = (speed / spare).ceil().max(1.0) as u64;
    #[allow(clippy::cast_precision_loss)]
    let acceleration = -velocity / seconds as f64;
    FlightPlan::of([Operation::Burn { acceleration, seconds }])
  };
  let (path, end_velocity, gravity) = fly_turns(entities, &plan, start, velocity, thrust);
  let course = FlightPathResult {
    path,
    end_velocity,
    plan,
    mode: PathMode::default(),
  };
  (course, gravity)
}

/// A ship's whole way onto the orbit `order` asks for, as a course: every
/// burn and fall in the plan, worked out among the planets as the coming
/// turns will have them; and when it has her on the orbit, in seconds.
///
/// # Errors
/// If the body is not there, or no way onto the orbit is found.
fn onto_orbit(
  entities: &Entities, bodies: &[Body], order: &OrbitOrder, ship: &str, start: Vec3, velocity: Vec3, thrust: f64,
) -> Result<(Plotted, Option<f64>), String> {
  let route = order
    .route(entities.bodies_ahead(), start, velocity, thrust)
    .ok_or_else(|| format!("{} is not there to orbit.", order.body))?;
  if route.on_orbit_after.is_none() && route.impact.is_none() {
    return Err(format!(
      "{ship}'s computer finds no way onto that orbit within {ROUTE_TURNS} turns."
    ));
  }
  // The plan is flown through the pull as it is, so the only word gravity
  // has on it is whether it ends in the ground.
  let gravity = route.impact.clone().map(|body| CourseGravity {
    strongest_pull: 0.0,
    planned_thrust: thrust / G,
    thrust: thrust / G,
    impact: Some(body),
  });
  // Already on it: the route she falls round over the next few turns.
  let path = if route.path.len() > 1 {
    route.path
  } else {
    falling(bodies, start, velocity).path
  };
  let course = FlightPathResult {
    path,
    end_velocity: route.end_velocity,
    plan: route.plan,
    mode: PathMode::default(),
  };
  Ok(((course, gravity), route.on_orbit_after))
}

/// A course, and what gravity did to it.
type Plotted = (FlightPathResult, Option<CourseGravity>);

/// The planet an Orbit or Land `order` is given about, among `bodies`.
fn target_planet<'a>(
  bodies: &'a [Body], target: Option<&CourseTarget>, order: &str, only: &str,
) -> Result<&'a Body, String> {
  let Some(CourseTarget::Entity(name)) = target else {
    return Err(format!("{order} needs a planet as its target."));
  };
  bodies
    .iter()
    .find(|body| &body.name == name)
    .ok_or_else(|| format!("{name} is not a planet: {only}."))
}

/// A ship already on her orbit: no burn, and the route she falls round over
/// the next few turns.
fn falling(bodies: &[Body], start: Vec3, velocity: Vec3) -> FlightPathResult {
  let mut path = vec![start];
  let (mut position, mut velocity) = (start, velocity);
  for turn in 0..HELD_BURN_TURNS {
    let flown = fly_with(
      &later(bodies, f64::from(turn) * DELTA_TIME_F64),
      position,
      velocity,
      &[(Vec3::zero(), DELTA_TIME_F64)],
      Drive::GravCompOff(0.0),
    );
    (position, velocity) = (flown.position, flown.velocity);
    path.push(position);
  }
  FlightPathResult {
    path,
    end_velocity: velocity,
    plan: FlightPlan::default(),
    mode: PathMode::default(),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  use crate::ship::ShipDesignTemplate;
  use cgmath::assert_relative_eq;
  use std::sync::Arc;

  /// Two ships 10,000 km apart, the second moving, and a 6,000 km world
  /// pulling 1 G at its surface well clear of both.
  fn world() -> Entities {
    let mut entities = Entities::new();
    let design = Arc::new(ShipDesignTemplate {
      maneuver: 2,
      ..Default::default()
    });
    entities.add_ship("Hunter".to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    entities.add_ship(
      "Quarry".to_string(),
      Vec3::new(1.0e7, 0.0, 0.0),
      Vec3::new(0.0, 1000.0, 0.0),
      &design,
      None,
      None,
    );
    let radius = 6.0e6;
    // 14,000 km above the world, which pulls 0.09 G there.
    entities.add_ship(
      "Lander".to_string(),
      Vec3::new(0.0, 0.0, 8.0e7),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities
      .add_planet(
        "World".to_string(),
        Vec3::new(0.0, 0.0, 1.0e8),
        "blue".to_string(),
        None,
        radius,
        G * radius * radius / 6.673e-11,
        vec![],
      )
      .unwrap();
    entities
  }

  fn ask(entities: &Entities, target: Option<CourseTarget>, order: CourseOrder) -> Result<CourseMsg, String> {
    ask_for("Hunter", entities, target, order)
  }

  fn ask_for(
    ship: &str, entities: &Entities, target: Option<CourseTarget>, order: CourseOrder,
  ) -> Result<CourseMsg, String> {
    plot(
      entities,
      &PlotCourseMsg {
        ship: ship.to_string(),
        target,
        grav_comp_off: false,
        order,
      },
    )
  }

  #[test]
  fn navigate_meets_a_ship_short_of_her_and_says_what_it_took_her_for() {
    let entities = world();
    let course = ask(
      &entities,
      Some(CourseTarget::Entity("Quarry".to_string())),
      CourseOrder::Navigate {
        standoff: None,
        overrides: TargetOverrides::default(),
      },
    )
    .unwrap();
    let state = course.target.clone().unwrap();
    assert_eq!(state.position, Vec3::new(1.0e7, 0.0, 0.0));
    assert_eq!(state.velocity, Vec3::new(0.0, 1000.0, 0.0));
    assert_relative_eq!(state.standoff, SHIP_STANDOFF);
    // No contact, so what the Quarry is burning is not known.
    assert_eq!(state.acceleration, None);
    assert_relative_eq!(course.end_velocity, state.velocity, epsilon = 10.0);
    assert!(course.gravity.is_none());

    // The pilot's own figures replace the computer's.
    let course = ask(
      &entities,
      Some(CourseTarget::Entity("Quarry".to_string())),
      CourseOrder::Navigate {
        standoff: Some(0.0),
        overrides: TargetOverrides {
          velocity: Some(Vec3::zero()),
          ..TargetOverrides::default()
        },
      },
    )
    .unwrap();
    assert_eq!(course.target.as_ref().unwrap().velocity, Vec3::zero());
    assert_relative_eq!(*course.path.last().unwrap(), Vec3::new(1.0e7, 0.0, 0.0), epsilon = 20_000.0);
  }

  #[test]
  fn toward_and_away_hold_a_burn_along_the_line_to_the_target() {
    let entities = world();
    let quarry = Some(CourseTarget::Entity("Quarry".to_string()));
    let toward = ask(&entities, quarry.clone(), CourseOrder::Toward { thrust: None }).unwrap();
    assert_relative_eq!(toward.plan.first().0, Vec3::new(2.0 * G, 0.0, 0.0), epsilon = 1e-9);
    let away = ask(&entities, quarry, CourseOrder::Away { thrust: Some(1.0) }).unwrap();
    assert_relative_eq!(away.plan.first().0, Vec3::new(-G, 0.0, 0.0), epsilon = 1e-9);
    assert!(away.path.last().unwrap().x < 0.0);
  }

  #[test]
  fn stop_and_manual_need_no_target_and_the_others_do() {
    let entities = world();
    let stop = ask(&entities, None, CourseOrder::Stop).unwrap();
    assert!(stop.end_velocity.magnitude() < 1e-6, "{:?}", stop.end_velocity);
    let manual = ask(
      &entities,
      None,
      CourseOrder::Manual {
        acceleration: Vec3::new(0.0, G, 0.0),
      },
    )
    .unwrap();
    assert_eq!(manual.plan.first().0, Vec3::new(0.0, G, 0.0));
    assert!(ask(&entities, None, CourseOrder::Toward { thrust: None }).is_err());
    assert!(ask(
      &entities,
      Some(CourseTarget::Entity("Hunter".to_string())),
      CourseOrder::Toward { thrust: None }
    )
    .is_err());
  }

  /// The jump shadow is a target like any other: Navigate brings her to rest
  /// just past the nearest body's 100-diameter limit, ready to jump, and
  /// Toward and Away burn along the line to it.
  #[test]
  fn the_jump_shadow_is_the_nearest_place_she_can_jump() {
    let entities = world();
    // Hunter is 100,000 km from the world's centre; its limit is 200 radii.
    let edge = Vec3::new(0.0, 0.0, 1.0e8 - 200.0 * 6.0e6 * crate::entity::JUMP_SHADOW_MARGIN);
    assert_relative_eq!(entities.jump_shadow(Vec3::zero()), edge, epsilon = 1.0);
    let shadow = || Some(CourseTarget::JumpShadow);
    let there = ask(
      &entities,
      shadow(),
      CourseOrder::Navigate {
        standoff: None,
        overrides: TargetOverrides::default(),
      },
    )
    .unwrap();
    assert_relative_eq!(*there.path.last().unwrap(), edge, max_relative = 1e-4);
    assert!(there.end_velocity.magnitude() < 1.0, "{:?}", there.end_velocity);
    let toward = ask(&entities, shadow(), CourseOrder::Toward { thrust: None }).unwrap();
    assert!(toward.plan.first().0.z < 0.0, "{:?}", toward.plan.first());
    // Clear of every limit already, it is where she is.
    let far = Vec3::new(0.0, 0.0, -5.0e9);
    assert_eq!(entities.jump_shadow(far), far);
  }

  #[test]
  fn a_course_into_a_planet_says_so() {
    let entities = world();
    let to_world = || Some(CourseTarget::Entity("World".to_string()));
    let course = ask_for("Lander", &entities, to_world(), CourseOrder::Toward { thrust: None }).unwrap();
    // 14,000 km to the surface at 2 G: inside five turns.
    let gravity = course.gravity.clone().unwrap();
    assert_eq!(gravity.impact.as_deref(), Some("World"));
    let world_centre = Vec3::new(0.0, 0.0, 1.0e8);
    assert_relative_eq!(
      (*course.path.last().unwrap() - world_centre).magnitude(),
      6.0e6,
      max_relative = 1e-6
    );
    // Navigate stops a tenth of a radius above it.
    let course = ask_for(
      "Lander",
      &entities,
      to_world(),
      CourseOrder::Navigate {
        standoff: None,
        overrides: TargetOverrides::default(),
      },
    )
    .unwrap();
    assert_relative_eq!(course.target.as_ref().unwrap().standoff, 6.6e6);
    let gravity = course.gravity.expect("the world pulls on the way in");
    assert!(gravity.impact.is_none(), "{gravity:?}");
    // The Hunter, 100,000 km off, is clear of it.
    assert!(ask(&entities, None, CourseOrder::Stop).unwrap().gravity.is_none());
  }

  #[test]
  fn orbit_flies_her_onto_a_circle_round_a_planet_and_says_which() {
    let entities = world();
    let course = ask_for(
      "Lander",
      &entities,
      Some(CourseTarget::Entity("World".to_string())),
      CourseOrder::Orbit { altitude: Some(2.0e6) },
    )
    .unwrap();
    // The plan is her whole way there, and ends with her falling round it.
    assert!(course.on_orbit_after.is_some());
    assert_eq!(course.plan.operations().last(), Some(&Operation::drive_idle(None)));
    // From 14,000 km up she is flown down to 2,000 km.
    let world_centre = Vec3::new(0.0, 0.0, 1.0e8);
    let end = (*course.path.last().unwrap() - world_centre).magnitude();
    assert_relative_eq!(end, 8.0e6, max_relative = 0.01);
    // Only planets can be orbited.
    assert!(ask(
      &entities,
      Some(CourseTarget::Entity("Quarry".to_string())),
      CourseOrder::Orbit { altitude: None }
    )
    .is_err());
  }

  #[test]
  fn land_brings_a_streamlined_ship_to_a_stop_just_above_the_ground() {
    let entities = world();
    let to_world = || Some(CourseTarget::Entity("World".to_string()));
    let refused = ask_for("Lander", &entities, to_world(), CourseOrder::Land).unwrap_err();
    assert!(refused.contains("streamlined"), "{refused}");
    entities.ships["Lander"].write().unwrap().design = Arc::new(ShipDesignTemplate {
      maneuver: 2,
      streamlined: true,
      ..Default::default()
    });
    let course = ask_for("Lander", &entities, to_world(), CourseOrder::Land).unwrap();
    // The plan ends by setting her down.
    assert_eq!(course.plan.lands_on(), Some("World"));
    assert!(matches!(course.plan.operations().last(), Some(Operation::SetDown { .. })));
    let gravity = course.gravity.as_ref().expect("the world pulls on the way down");
    assert!(gravity.impact.is_none(), "{gravity:?}");
    let world_centre = Vec3::new(0.0, 0.0, 1.0e8);
    let end = (*course.path.last().unwrap() - world_centre).magnitude();
    assert!((end - 6.0e6 - crate::gravity::LANDING_HOVER).abs() < 1.0e4, "ends {end}");
    // Only planets can be landed on.
    let quarry = Some(CourseTarget::Entity("Quarry".to_string()));
    assert!(ask_for("Lander", &entities, quarry, CourseOrder::Land).is_err());
  }

  /// Stop takes the speed off her as fast as her drive allows: one burn
  /// straight against her motion, for as long as that takes, ending at rest
  /// wherever that leaves her, not back where she started.
  #[test]
  fn stop_brakes_straight_to_rest_as_fast_as_the_drive_allows() {
    let entities = world();
    // Hunter is a 2 G ship; at 30 km/s she needs 30,000 / 19.6 seconds.
    entities.ships["Hunter"]
      .write()
      .unwrap()
      .set_velocity(Vec3::new(30_000.0, 0.0, 0.0));
    let stop = ask(&entities, None, CourseOrder::Stop).unwrap();
    let [Operation::Burn { acceleration, seconds }] = stop.plan.operations() else {
      panic!("one burn: {:?}", stop.plan.operations());
    };
    #[allow(clippy::cast_precision_loss)]
    let burn_for = *seconds as f64;
    assert_relative_eq!(burn_for, (30_000.0 / (2.0 * G)).ceil());
    assert!(
      acceleration.x < 0.0 && acceleration.y == 0.0 && acceleration.z == 0.0,
      "{acceleration:?}"
    );
    assert!(acceleration.magnitude() <= 2.0 * G + 1e-9);
    assert!(stop.end_velocity.magnitude() < 1e-6, "{:?}", stop.end_velocity);
    // She carries on 46,000 km while she brakes, and stays there.
    let end = stop.path.last().unwrap();
    assert_relative_eq!(end.x, 30_000.0 * burn_for / 2.0, max_relative = 1e-3);

    // Already at rest there is nothing to do.
    entities.ships["Hunter"].write().unwrap().set_velocity(Vec3::zero());
    let still = ask(&entities, None, CourseOrder::Stop).unwrap();
    assert!(still.plan.empty());
  }

  /// A gas giant going round its sun at about 13 km/s, and a 6 G ship at
  /// rest `ahead` metres along its path and `aside` metres off it.
  fn in_a_giants_path(ahead: f64, aside: f64) -> Entities {
    let mut entities = Entities::new();
    entities
      .add_planet(
        "Sun".to_string(),
        Vec3::zero(),
        "yellow".to_string(),
        None,
        7.0e8,
        1.989e30,
        vec![],
      )
      .unwrap();
    entities
      .add_planet(
        "Giant".to_string(),
        Vec3::new(7.8e11, 0.0, 0.0),
        "orange".to_string(),
        Some("Sun".to_string()),
        7.0e7,
        1.9e27,
        vec![],
      )
      .unwrap();
    entities.fixup_pointers().unwrap();
    let giant = entities.planets["Giant"].read().unwrap().clone();
    let along = giant.get_velocity().normalize();
    let design = Arc::new(ShipDesignTemplate {
      maneuver: 6,
      power: 10_000,
      ..Default::default()
    });
    entities.add_ship(
      "Runner".to_string(),
      giant.get_position() + along * ahead + Vec3::new(aside, 0.0, 0.0),
      Vec3::zero(),
      &design,
      None,
      None,
    );
    entities
  }

  /// A hard burn made with grav-comp off past a giant going round its sun:
  /// she comes away far faster than the same burn takes her in empty space,
  /// the giant's motion added to her drive's. The plan says it all: the
  /// burn, then the drive idle. Assigned, it is flown where it was drawn.
  #[test]
  fn a_hard_burn_past_a_moving_giant_gains_her_more_than_her_drive_does() {
    // Starting just behind the giant and 400,000 km off its path, she burns
    // flat out for two turns, across its path and a little ahead.
    let mut entities = in_a_giants_path(-1.0e8, -4.0e8);
    let angle = 15_f64.to_radians();
    let burn = Vec3::new(angle.cos(), 0.0, angle.sin()) * 6.0 * G;
    let course = FlightPathResult {
      path: vec![],
      end_velocity: Vec3::zero(),
      plan: FlightPlan::of([Operation::Burn {
        acceleration: burn,
        seconds: 2 * DELTA_TIME,
      }]),
      mode: PathMode::default(),
    };
    let runner = entities.ships["Runner"].read().unwrap().clone();
    let fly = |entities: &Entities| {
      with_grav_comp_off(entities, &course, runner.get_position(), runner.get_velocity(), 6.0 * G)
    };
    let (flung, gravity) = fly(&entities);
    let mut empty = in_a_giants_path(-1.0e8, -4.0e8);
    empty.planets.remove("Giant");
    let (alone, _) = fly(&empty);
    let (speed, drive) = (flung.end_velocity.magnitude(), alone.end_velocity.magnitude());
    assert!(gravity.as_ref().is_some_and(|gravity| gravity.impact.is_none()), "{gravity:?}");
    // Two turns at 6 G is 42 km/s; the giant adds more than half as much again.
    assert!((drive - 2.0 * DELTA_TIME_F64 * 6.0 * G).abs() < 100.0, "{drive:.0} m/s");
    assert!(
      speed > drive + 20_000.0,
      "{speed:.0} m/s against {drive:.0} m/s on her drive alone"
    );
    assert_eq!(
      flung.plan.operations(),
      [
        Operation::GravCompOff {
          acceleration: burn,
          seconds: Some(2 * DELTA_TIME)
        },
        Operation::drive_idle(None)
      ]
    );

    entities.ships["Runner"].write().unwrap().set_flight_plan(&flung.plan).unwrap();
    let mut rng = <rand::rngs::SmallRng as rand::SeedableRng>::seed_from_u64(1);
    for (turn, drawn) in flung.path.iter().enumerate().skip(1) {
      let snapshot = entities.ship_deep_copy();
      entities.update_all(&snapshot, &crate::action::BoostMap::default(), &mut rng);
      let at = entities.ships["Runner"].read().unwrap().get_position();
      assert!(
        (at - drawn).magnitude() < 1_000.0,
        "turn {turn}: {:.0} m off",
        (at - drawn).magnitude()
      );
    }
  }

  #[test]
  fn an_order_past_the_limits_is_refused() {
    let entities = world();
    let far = Vec3::new(1.1e13, 0.0, 0.0);
    let world = || Some(CourseTarget::Entity("World".to_string()));
    let navigate = |standoff, overrides| CourseOrder::Navigate { standoff, overrides };
    let given = TargetOverrides::default;
    for (target, order) in [
      (Some(CourseTarget::Point(far)), navigate(None, given())),
      (world(), navigate(Some(f64::INFINITY), given())),
      (
        world(),
        navigate(
          None,
          TargetOverrides {
            position: Some(far),
            ..given()
          },
        ),
      ),
      (
        world(),
        navigate(
          None,
          TargetOverrides {
            velocity: Some(far),
            ..given()
          },
        ),
      ),
      (
        world(),
        navigate(
          None,
          TargetOverrides {
            acceleration: Some(far),
            ..given()
          },
        ),
      ),
      (world(), CourseOrder::Toward { thrust: Some(1e6) }),
      (world(), CourseOrder::Away { thrust: Some(1e6) }),
      (world(), CourseOrder::Orbit { altitude: Some(1e14) }),
      (None, CourseOrder::Manual { acceleration: far }),
    ] {
      let asked = format!("{target:?} {order:?}");
      let refused = ask(&entities, target, order).unwrap_err();
      assert!(refused.contains("limit"), "{asked}: {refused}");
    }
  }
}
