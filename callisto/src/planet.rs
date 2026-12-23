use cgmath::{ElementWise, InnerSpace, Zero};
use derivative::Derivative;
use serde::{Deserialize, Deserializer, Serialize};
use serde_with::{serde_as, skip_serializing_none};

use crate::debug;
use crate::entity::{Entity, Vec3, DELTA_TIME, G};
use crate::payloads::Vec3asVec;

// This is the Gravitational Constant, not the acceleration due to gravity which is defined as G and used
// more widely in this codebase.  So intentionally not "pub"
const G_CONST: f64 = 6.673e-11;

/// Deserialize f64 from either a number or a string (including scientific notation)
fn deserialize_f64_flexible<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
  D: Deserializer<'de>,
{
  #[derive(Deserialize)]
  #[serde(untagged)]
  enum F64OrString {
    Number(f64),
    String(String),
  }

  match F64OrString::deserialize(deserializer)? {
    F64OrString::Number(n) => Ok(n),
    F64OrString::String(s) => s.parse::<f64>().map_err(serde::de::Error::custom),
  }
}

// Visual effects enum for planet rendering
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlanetVisualEffect {
  PhongLighting,
  NoiseTexture,
  Continents,
  StripedBands,
  AtmosphereRing,
  PlanetaryRing,
  LatitudeColor,
  AnimatedClouds,
}

impl PlanetVisualEffect {
  /// Convert effect to its bit flag value
  #[must_use]
  pub fn to_bit(&self) -> u32 {
    match self {
      PlanetVisualEffect::PhongLighting => 1 << 0,
      PlanetVisualEffect::NoiseTexture => 1 << 1,
      PlanetVisualEffect::Continents => 1 << 2,
      PlanetVisualEffect::StripedBands => 1 << 3,
      PlanetVisualEffect::AtmosphereRing => 1 << 4,
      PlanetVisualEffect::PlanetaryRing => 1 << 5,
      PlanetVisualEffect::LatitudeColor => 1 << 6,
      PlanetVisualEffect::AnimatedClouds => 1 << 7,
    }
  }
}

/// Convert a set of effects to a bitmask
#[must_use]
pub fn effects_to_bitmask(effects: &[PlanetVisualEffect]) -> u32 {
  effects.iter().map(PlanetVisualEffect::to_bit).fold(0, |acc, bit| acc | bit)
}

#[derive(Derivative)]
#[derivative(PartialEq)]
#[skip_serializing_none]
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone)]

pub struct Planet {
  name: String,
  #[serde_as(as = "Vec3asVec")]
  position: Vec3,
  #[serde_as(as = "Vec3asVec")]
  velocity: Vec3,
  // Any valid color string OR a string starting with "!" then referring to a special template
  pub color: String,
  pub radius: f64,
  #[serde(deserialize_with = "deserialize_f64_flexible")]
  pub mass: f64,
  #[serde(default)]
  pub primary: Option<String>,
  // Dependency is used to enforce order of update.  Lower values (e.g. a star with value 0) are updated first.
  // Not needed to be passed in JSON to the client; not needed for comparison operations.
  #[serde(skip)]
  #[derivative(PartialEq = "ignore")]
  pub dependency: u32,

  // Set of visual effects to apply to this planet. Empty if no effects.
  #[serde(default)]
  pub visual_effects: Vec<PlanetVisualEffect>,
}

/// How far from a planet's centre it pulls at 2, 1, 1/2 and 1/4 G: the rings
/// a client draws round it. `None` where that is under the surface.
#[skip_serializing_none]
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct GravityWells {
  pub gravity_radius_2: Option<f64>,
  pub gravity_radius_1: Option<f64>,
  pub gravity_radius_05: Option<f64>,
  pub gravity_radius_025: Option<f64>,
}

fn gravity_radius(power: f64, mass: f64) -> f64 {
  const GRAVITY_CONST: f64 = 6.674e-11;
  (GRAVITY_CONST * mass / (G * power)).sqrt()
}

fn above_surface_or_none(surface: f64, distance: f64) -> Option<f64> {
  if distance < surface {
    None
  } else {
    Some(distance)
  }
}
impl Planet {
  /// Creates a planet, moving with its orbit round `primary` if it has one.
  ///
  /// # Arguments
  /// * `name` - The planet's name, unique in its world.
  /// * `position` - Where its centre is, in metres.
  /// * `color` - A color string, or a special template's name after a `!`.
  /// * `radius` - Its radius, in metres.
  /// * `mass` - Its mass, in kilograms.
  /// * `primary` - The body it goes round, or `None` for a star.
  /// * `dependency` - Its place in the order planets are moved in: more than its primary's.
  ///
  /// # Returns
  /// The planet, with no visual effects.
  #[must_use]
  pub fn new(
    name: String, position: Vec3, color: String, radius: f64, mass: f64, primary: Option<&Planet>, dependency: u32,
  ) -> Self {
    let velocity = primary.map_or_else(Vec3::zero, |primary| orbital_velocity(&name, position, primary));
    Planet {
      name,
      position,
      velocity,
      color,
      radius,
      mass,
      primary: primary.map(|primary| primary.name.clone()),
      dependency,
      visual_effects: Vec::new(),
    }
  }

  /// The rings drawn round the planet, worked out from its mass. Sent to
  /// clients with the world and never stored, so a scenario file has none.
  #[must_use]
  pub fn gravity_wells(&self) -> GravityWells {
    let ring = |power| above_surface_or_none(self.radius, gravity_radius(power, self.mass));
    GravityWells {
      gravity_radius_2: ring(2.0),
      gravity_radius_1: ring(1.0),
      gravity_radius_05: ring(0.5),
      gravity_radius_025: ring(0.25),
    }
  }

  /// Get the visual effects as a bitmask for efficient checking
  #[must_use]
  pub fn get_visual_effects_bitmask(&self) -> u32 {
    effects_to_bitmask(&self.visual_effects)
  }

  /// How the planet's velocity changes, in m/s^2: zero for a planet that
  /// goes round nothing.
  ///
  /// A planet is moved round its primary in a circle in the x, z plane (see
  /// [`Planet::orbit`]) at the speed its primary's pull holds it on that
  /// circle with, so this is that pull, and with it whatever its primary is
  /// accelerated by in turn.
  ///
  /// # Arguments
  /// * `find` - Looks up a planet of the same world by name.
  ///
  /// # Returns
  /// The acceleration, in m/s^2. A primary `find` does not know pulls nothing.
  #[must_use]
  pub fn acceleration<'a>(&self, find: &impl Fn(&str) -> Option<&'a Planet>) -> Vec3 {
    let Some(primary) = self.primary.as_deref().and_then(find) else {
      return Vec3::zero();
    };
    let out = Vec3::new(1.0, 0.0, 1.0).mul_element_wise(self.position - primary.get_position());
    let inward = if out.magnitude() >= 1.0 {
      -out.normalize_to(G_CONST * primary.mass / out.magnitude2())
    } else {
      Vec3::zero()
    };
    inward + primary.acceleration(find)
  }

  /// Puts the planet at the velocity its orbit round `primary` has where it is now.
  ///
  /// # Arguments
  /// * `primary` - The body it goes round.
  pub fn orbit(&mut self, primary: &Planet) {
    self.velocity = orbital_velocity(&self.name, self.position, primary);
  }

  /// Moves the planet along its orbit for one turn.
  ///
  /// # Arguments
  /// * `primary` - The body it goes round, already moved for the turn. `None` leaves the planet where it is.
  pub fn update(&mut self, primary: Option<&Planet>) {
    // To avoid error and avoid making this overly complex, we're going to go in small steps of time.
    // If this ends up being too expensive in the long run we have to find a new approach.
    const MINI_STEP: u32 = 10;

    debug!("(Planet.update) Updating planet {:?}", self.name);
    let Some(primary) = primary else {
      debug!("(Planet.update) Planet {} has no primary.", self.name);
      return;
    };

    let mut time: u64 = 0;
    let orig_velocity = self.velocity;
    while time < DELTA_TIME {
      let old_velocity = self.velocity;
      self.orbit(primary);

      // Now that we have velocity, move the planet the average of the prior velocity and the new velocity
      self.position += (old_velocity + self.velocity) / 2.0 * f64::from(MINI_STEP);
      time += u64::from(MINI_STEP);
    }
    debug!(
      "(Planet.update) Planet {} old velocity {:?} new velocity: {:?}",
      self.name, orig_velocity, self.velocity
    );
  }
}

/// The velocity that keeps a planet on a circular orbit in the x, z plane.
///
/// # Arguments
/// * `name` - The planet's name, for the log.
/// * `position` - Where the planet is, in metres.
/// * `primary` - The body it goes round.
///
/// # Returns
/// The velocity in m/s, the primary's own included.
fn orbital_velocity(name: &str, position: Vec3, primary: &Planet) -> Vec3 {
  // We assume orbits are just on the x, z plane and around the primary.
  let orbit_radius = Vec3::new(1.0, 0.0, 1.0).mul_element_wise(position - primary.get_position());
  // Straight above or below the primary there is no orbit in the x, z plane
  // to follow, and the tangent below would be NaN. Ride along instead.
  if orbit_radius.magnitude() < 1.0 {
    return primary.get_velocity();
  }
  let speed = (G_CONST * primary.mass / orbit_radius.magnitude()).sqrt();

  let tangent = Vec3::new(-orbit_radius.z, 0.0, orbit_radius.x).normalize();
  debug!("(planet.orbital_velocity) Planet {name} orbit radius = {orbit_radius:?}, speed = {speed}, tangent = {tangent:?}, tangent*speed = {:?}", tangent * speed);

  tangent * speed + primary.get_velocity()
}

impl Entity for Planet {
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

#[cfg(test)]
mod tests {
  use super::*;
  use crate::entity::Vec3;

  #[test_log::test]
  fn test_get_set() {
    //A unit test to test the get and set functions.
    let mut planet = Planet::new(
      String::from("Sun"),
      Vec3::zero(),
      String::from("yellow"),
      6.96e8,
      1.989e30,
      None,
      0,
    );

    assert_eq!(planet.get_name(), "Sun");
    assert_eq!(planet.get_position(), Vec3::zero());
    assert_eq!(planet.get_velocity(), Vec3::zero());
    planet.set_name("Sun2".to_string());
    planet.set_position(Vec3::new(1000.0, 2000.0, 3000.0));
    planet.set_velocity(Vec3::new(4000.0, 5000.0, 6000.0));
    assert_eq!(planet.get_name(), "Sun2");
    assert_eq!(planet.get_position(), Vec3::new(1000.0, 2000.0, 3000.0));
    assert_eq!(planet.get_velocity(), Vec3::new(4000.0, 5000.0, 6000.0));
  }
  /// A moon is held on its circle by its planet's pull, and its planet by
  /// the sun's: both bend the moon's path.
  #[test_log::test]
  fn a_moon_is_bent_by_its_planet_and_by_the_sun_that_bends_its_planet() {
    let orbiting = |name: &str, at: Vec3, mass: f64, primary: Option<&Planet>| {
      Planet::new(name.to_string(), at, String::from("grey"), 1.0e6, mass, primary, 0)
    };
    let sun = orbiting("Sun", Vec3::zero(), 1.989e30, None);
    let earth = orbiting("Earth", Vec3::new(1.496e11, 0.0, 0.0), 5.972e24, Some(&sun));
    let moon = orbiting("Moon", Vec3::new(1.496e11, 0.0, 3.844e8), 7.35e22, Some(&earth));
    let find = |name: &str| [&sun, &earth].into_iter().find(|planet| planet.name == name);
    assert_eq!(sun.acceleration(&find), Vec3::zero());
    // The Earth is bent toward the Sun, as hard as the Sun pulls at its distance.
    let by_sun = earth.acceleration(&find);
    assert!(
      (by_sun.x + G_CONST * 1.989e30 / 1.496e11_f64.powi(2)).abs() < 1e-9,
      "{by_sun:?}"
    );
    // The moon is bent toward the Earth, as hard as it pulls at the moon's
    // distance, and toward the Sun with the Earth.
    let bend = moon.acceleration(&find);
    assert!((bend.z + G_CONST * 5.972e24 / 3.844e8_f64.powi(2)).abs() < 1e-9, "{bend:?}");
    assert!((bend.x - by_sun.x).abs() < 1e-12, "{bend:?}");
  }

  /// A planet set straight above its primary has no orbit to follow: it
  /// stays put rather than going NaN (Corvus Crest in Salif did).
  #[test_log::test]
  fn a_planet_above_its_primary_stays_finite() {
    let sun = Planet::new(
      String::from("Sun"),
      Vec3::zero(),
      String::from("yellow"),
      6.96e8,
      1.989e30,
      None,
      0,
    );
    let mut planet = Planet::new(
      String::from("Above"),
      Vec3::new(0.0, 1e9, 0.0),
      String::from("blue"),
      6.371e6,
      5.97e24,
      Some(&sun),
      1,
    );
    planet.update(Some(&sun));
    assert_eq!(planet.get_position(), Vec3::new(0.0, 1e9, 0.0));
    assert_eq!(planet.get_velocity(), Vec3::zero());
  }

  #[test_log::test]
  fn test_planet_update() {
    const TARGET_DISTANCE: f64 = 1_000_000_000.0;

    let _ = pretty_env_logger::try_init();
    // Create a primary (Sun) for the planet
    let sun = Planet::new(
      String::from("Sun"),
      Vec3::zero(),
      String::from("yellow"),
      6.96e8,
      1.989e30,
      None,
      0,
    );

    let mut planet = Planet::new(
      String::from("Earth"),
      Vec3::new(TARGET_DISTANCE, 0.0, 0.0),
      String::from("blue"),
      6.371e6,
      5.97e24,
      Some(&sun),
      1,
    );

    // Initial position and velocity
    let initial_position = planet.get_position();
    let initial_velocity = planet.get_velocity();

    // Update the planet
    planet.update(Some(&sun));

    // Check that the position has changed
    assert_ne!(
      planet.get_position(),
      initial_position,
      "Planet position should change after update"
    );

    let initial_position = planet.get_position();

    // Velocity doesn't actually change on first update as
    // velocity vector created on planet creation is same as on first update.
    assert_ne!(
      planet.get_velocity(),
      initial_velocity,
      "Planet velocity should change after update."
    );

    // Update the planet
    planet.update(Some(&sun));

    // Check that the position has changed
    assert_ne!(
      planet.get_position(),
      initial_position,
      "Planet position should change after update"
    );

    // Check velocity has changed.
    assert_ne!(
      planet.get_velocity(),
      initial_velocity,
      "Planet velocity should change after second update."
    );

    // Check that the planet is still orbiting around the primary (Sun)
    let sun_position = sun.get_position();
    let distance_to_sun = (planet.get_position() - sun_position).magnitude();

    println!("Distance to Sun: {distance_to_sun}");

    // The distance should be roughly constant (allowing for some numerical error)
    assert!(
      (distance_to_sun - TARGET_DISTANCE).abs() < TARGET_DISTANCE / 100.0,
      "Planet should maintain a roughly constant distance from the Sun: {}",
      (distance_to_sun - TARGET_DISTANCE).abs()
    );

    // Velocity should be perpendicular to the position vector (circular orbit). However we have plenty of error in
    // this math.  5e12 (really 0.5e13) is about half a percent error.
    let position_velocity_dot = (planet.get_position() - sun.get_position()).dot(planet.get_velocity());
    assert!(
      position_velocity_dot.abs() < 5e12,
      "Velocity should be perpendicular to the position vector: {position_velocity_dot}"
    );
  }

  #[test_log::test]
  fn test_planet_visual_effects_deserialize_with_rust_enum_names() {
    let json = r#"
      {
        "name": "Fun",
        "position": [0.0, 0.0, 0.0],
        "velocity": [0.0, 0.0, 0.0],
        "color": "blue",
        "radius": 5500000.0,
        "mass": 3.557e24,
        "visual_effects": ["AtmosphereRing", "LatitudeColor"]
      }
    "#;

    let planet: Planet = serde_json::from_str(json).unwrap();

    assert_eq!(
      planet.visual_effects,
      vec![PlanetVisualEffect::AtmosphereRing, PlanetVisualEffect::LatitudeColor]
    );
  }

  #[test_log::test]
  fn test_planet_visual_effects_deserialize_planetary_ring() {
    let json = r#"
      {
        "name": "Ringed",
        "position": [0.0, 0.0, 0.0],
        "velocity": [0.0, 0.0, 0.0],
        "color": "gold",
        "radius": 6000000.0,
        "mass": 4.0e24,
        "visual_effects": ["PlanetaryRing", "AnimatedClouds"]
      }
    "#;

    let planet: Planet = serde_json::from_str(json).unwrap();

    assert_eq!(
      planet.visual_effects,
      vec![PlanetVisualEffect::PlanetaryRing, PlanetVisualEffect::AnimatedClouds]
    );
  }

  #[test_log::test]
  fn test_planet_visual_effects_deserialize_continents() {
    let json = r#"
      {
        "name": "Terra",
        "position": [0.0, 0.0, 0.0],
        "velocity": [0.0, 0.0, 0.0],
        "color": "navy",
        "radius": 6100000.0,
        "mass": 4.5e24,
        "visual_effects": ["Continents", "AtmosphereRing"]
      }
    "#;

    let planet: Planet = serde_json::from_str(json).unwrap();

    assert_eq!(
      planet.visual_effects,
      vec![PlanetVisualEffect::Continents, PlanetVisualEffect::AtmosphereRing]
    );
  }
}
