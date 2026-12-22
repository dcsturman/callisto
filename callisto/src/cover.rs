//! Cover: planets and moons stand between ships.
//!
//! Traveller has nothing to say about a world in the line of fire, so this is
//! common sense (see FAQ.md):
//! - a ship cannot find or hold sensor contact through a body;
//! - direct fire cannot pass through one;
//! - a missile or torpedo whose flight takes it into one hits that instead.
//!
//! A ship can still be fired on over the horizon with ordnance launched on a
//! contact handed off by a team-mate who can see it: the missile flies round
//! if its path allows.

use cgmath::InnerSpace;

use crate::entity::Vec3;
use crate::gravity::Body;

/// The body, if any, standing between `from` and `to` as the bodies are now.
#[must_use]
pub fn blocking(bodies: &[Body], from: Vec3, to: Vec3) -> Option<&Body> {
  bodies.iter().find(|body| {
    let along = to - from;
    let length = along.magnitude2();
    // The point on the line between them nearest the body's centre.
    let fraction = if length > 0.0 {
      ((body.position - from).dot(along) / length).clamp(0.0, 1.0)
    } else {
      0.0
    };
    (from + along * fraction - body.position).magnitude() < body.radius
  })
}

/// How many points a flight is checked at; a turn's flight is short beside
/// any world.
const SAMPLES: u32 = 64;

/// The body, if any, that something flying straight from `from` to `to` over
/// `duration` seconds meets on the way, the bodies moving as they do; and
/// where it meets it.
#[must_use]
pub fn hits_on_the_way(bodies: &[Body], from: Vec3, to: Vec3, duration: f64) -> Option<(&Body, Vec3)> {
  (1..=SAMPLES).find_map(|step| {
    let fraction = f64::from(step) / f64::from(SAMPLES);
    let at = from + (to - from) * fraction;
    bodies
      .iter()
      .find(|body| (at - body.position_at(duration * fraction)).magnitude() < body.radius)
      .map(|body| (body, at))
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use cgmath::Zero;

  fn moon() -> Body {
    Body {
      name: "Moon".to_string(),
      position: Vec3::zero(),
      velocity: Vec3::zero(),
      accel: Vec3::zero(),
      mu: 4.9e12,
      radius: 1.7e6,
    }
  }

  #[test]
  fn a_moon_between_two_ships_blocks_the_line_and_one_beside_it_does_not() {
    let bodies = [moon()];
    let (left, right) = (Vec3::new(-1.0e7, 0.0, 0.0), Vec3::new(1.0e7, 0.0, 0.0));
    assert_eq!(blocking(&bodies, left, right).map(|body| body.name.as_str()), Some("Moon"));
    // Passing 2,000 km off its centre clears a 1,700 km moon.
    let offset = Vec3::new(0.0, 2.0e6, 0.0);
    assert!(blocking(&bodies, left + offset, right + offset).is_none());
    // Both on the same side: the moon is behind one of them, not between.
    assert!(blocking(&bodies, Vec3::new(3.0e6, 0.0, 0.0), right).is_none());
  }

  #[test]
  fn a_flight_into_a_moving_moon_meets_it_where_it_has_got_to() {
    // The moon moves 4,000 km across the path in the turn, into the way of a
    // missile that would have passed 3,000 km clear of where it started.
    let mut moving = moon();
    moving.position = Vec3::new(0.0, -3.0e6, 0.0);
    moving.velocity = Vec3::new(0.0, 4.0e6 / 360.0, 0.0);
    let bodies = [moving];
    let (from, to) = (Vec3::new(-1.0e7, 0.0, 0.0), Vec3::new(1.0e7, 0.0, 0.0));
    assert!(blocking(&bodies, from, to).is_none(), "not in the way as the turn starts");
    let (body, at) = hits_on_the_way(&bodies, from, to, 360.0).expect("it moves into the way");
    assert_eq!(body.name, "Moon");
    assert!(at.x < 0.0, "met on the near side: {at:?}");
  }
}
