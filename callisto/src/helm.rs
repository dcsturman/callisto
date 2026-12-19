//! The helm: what the pilot asks of the navigation computer, turned into a
//! course to look at before it is assigned.
//!
//! Each order on the helm's mode slider (see [`CourseOrder`]) becomes a plan
//! and the route it flies, worked out here on the server: the target is taken
//! from the world as the pilot's sensors know it, and every course is flown
//! through the planets' gravity (see [`crate::gravity`]) so the pilot sees
//! what the ship will really do, collision included. Nothing is flown until
//! the plan is assigned.

use cgmath::{InnerSpace, Zero};

use crate::computer::{FlightPathResult, PathMode};
use crate::entity::{Entities, Entity, Vec3, DELTA_TIME_F64, G};
use crate::gravity::{
  cannot_land, fly_with, held_burn, landing_course, later, plot_course_among, Body, CourseGravity, Drive, OrbitOrder,
  HELD_BURN_TURNS, ROUTE_TURNS, SAFE_HEIGHT,
};
use crate::payloads::{CourseMsg, CourseOrder, CourseTarget, CourseTargetState, PlotCourseMsg};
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

/// Plot the course `msg` asks for.
///
/// # Errors
/// If the ship or the target does not exist, or the order needs a target and
/// has none.
///
/// # Panics
/// If the lock on a ship or planet cannot be obtained.
pub fn plot(entities: &Entities, msg: &PlotCourseMsg) -> Result<CourseMsg, String> {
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
  let ((course, gravity), state) = match &msg.order {
    CourseOrder::Navigate { standoff, overrides } => {
      let known = needs_target()?;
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
      let plotted = plot_course_among(
        &bodies,
        start,
        velocity,
        thrust,
        end,
        target_velocity,
        moving.then_some(target_velocity),
        acceleration,
      );
      let state = CourseTargetState {
        position,
        velocity: target_velocity,
        acceleration,
        standoff,
      };
      (plotted, Some(state))
    }
    CourseOrder::Toward { thrust: thrust_g } => (burn(*thrust_g, 1.0, needs_target()?), None),
    CourseOrder::Away { thrust: thrust_g } => (burn(*thrust_g, -1.0, needs_target()?), None),
    CourseOrder::Stop => (
      plot_course_among(&bodies, start, velocity, thrust, start, Vec3::zero(), None, None),
      None,
    ),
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
      let (mut course, gravity) = landing_course(&bodies, body, start, velocity, thrust);
      course.plan.push(Operation::SetDown {
        body: body.name.clone(),
      });
      ((course, gravity), None)
    }
  };

  Ok(CourseMsg {
    ship: msg.ship.clone(),
    course,
    gravity,
    target: state,
    on_orbit_after,
  })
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
  use crate::payloads::TargetOverrides;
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
    assert_eq!(stop.end_velocity, Vec3::zero());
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
}
