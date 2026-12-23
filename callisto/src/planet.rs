// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used)]

use std::sync::{Arc, RwLock};

use cgmath::{ElementWise, InnerSpace, Zero};
use derivative::Derivative;
use serde::{Deserialize, Deserializer, Serialize};
use serde_with::{serde_as, skip_serializing_none};

use crate::debug;
use crate::entity::{Entity, UpdateAction, Vec3, DELTA_TIME, G};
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
  #[serde(skip)]
  #[derivative(PartialEq = "ignore")]
  pub primary_ptr: Option<Arc<RwLock<Planet>>>,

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
  /// Constructor to create a new planet.
  ///
  /// # Panics
  ///
  /// Panics if the lock cannot be obtained to read the primary planet.
  #[allow(clippy::too_many_arguments)]
  #[must_use]
  pub fn new(
    name: String, position: Vec3, color: String, radius: f64, mass: f64, primary: Option<String>,
    primary_ptr: &Option<Arc<RwLock<Planet>>>, dependency: u32,
  ) -> Self {
    let mut p = Planet {
      name,
      position,
      velocity: Vec3::zero(),
      color,
      radius,
      mass,
      primary,
      primary_ptr: primary_ptr.clone(),
      dependency,
      visual_effects: Vec::new(),
    };

    if primary_ptr.is_some() {
      p.velocity = p.calculate_rotational_velocity().unwrap();
    }
    p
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
  /// [`Planet::calculate_rotational_velocity`]) at the speed its primary's
  /// pull holds it on that circle with, so this is that pull, and with it
  /// whatever its primary is accelerated by in turn.
  ///
  /// # Panics
  /// Panics if the lock cannot be obtained to read a primary.
  #[must_use]
  pub fn acceleration(&self) -> Vec3 {
    let Some(primary) = &self.primary_ptr else {
      return Vec3::zero();
    };
    let primary = primary.read().unwrap();
    let out = Vec3::new(1.0, 0.0, 1.0).mul_element_wise(self.position - primary.get_position());
    let inward = if out.magnitude() >= 1.0 {
      -out.normalize_to(G_CONST * primary.mass / out.magnitude2())
    } else {
      Vec3::zero()
    };
    inward + primary.acceleration()
  }

  /// Calculate the rotational velocity of the planet around its primary.
  ///
  /// # Errors
  ///
  /// Returns an error if the planet has no primary.
  ///
  /// # Panics
  ///
  /// Panics if the lock cannot be obtained to read the primary planet.
  pub fn calculate_rotational_velocity(&self) -> Result<Vec3, String> {
    // We assume orbits are just on the x, z plane and around the primary.
    let primary = self
      .primary_ptr
      .as_ref()
      .ok_or_else(|| format!("Planet {} has no primary.", self.name))?
      .read()
      .unwrap();
    let orbit_radius = Vec3::new(1.0, 0.0, 1.0).mul_element_wise(self.position - primary.get_position());
    // Straight above or below the primary there is no orbit in the x, z plane
    // to follow, and the tangent below would be NaN. Ride along instead.
    if orbit_radius.magnitude() < 1.0 {
      return Ok(primary.get_velocity());
    }
    let speed = (G_CONST * primary.mass / orbit_radius.magnitude()).sqrt();

    let tangent = Vec3::new(-orbit_radius.z, 0.0, orbit_radius.x).normalize();
    debug!("(Planet.calculate_rotational_velocity) Planet {} orbit radius = {:?}, speed = {}, tangent = {:?}, tangent*speed = {:?}",
            self.get_name(), orbit_radius, speed, tangent, tangent*speed);

    Ok(tangent * speed + primary.get_velocity())
  }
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

  fn update(&mut self) -> Option<UpdateAction> {
    debug!("(Planet.update) Updating planet {:?}", self.name);
    if let Some(_primary) = &self.primary_ptr {
      // To avoid error and avoid making this overly complex, we're going to go in small steps of time.
      // If this ends up being too expensive in the long run we have to find a new approach.
      const MINI_STEP: u32 = 10;

      let mut time: u64 = 0;
      let orig_velocity = self.velocity;
      let mut old_velocity;
      while time < DELTA_TIME {
        // Unwrap should be 100% safe here as we are in the "if let" statement
        old_velocity = self.velocity;
        self.velocity = self.calculate_rotational_velocity().unwrap();

        // Now that we have velocity, move the planet the average of the prior velocity and the new velocity
        self.position += (old_velocity + self.velocity) / 2.0 * f64::from(MINI_STEP);
        time += u64::from(MINI_STEP);
      }
      debug!(
        "(Planet.update) Planet {} old velocity {:?} new velocity: {:?}",
        self.name, orig_velocity, self.velocity
      );
    } else {
      debug!("(Planet.update) Planet {} has no primary.", self.name);
    }
    None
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
      &None,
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
    let orbiting = |name: &str, at: Vec3, mass: f64, primary: Option<(&str, &Arc<RwLock<Planet>>)>| {
      Arc::new(RwLock::new(Planet::new(
        name.to_string(),
        at,
        String::from("grey"),
        1.0e6,
        mass,
        primary.map(|(name, _)| name.to_string()),
        &primary.map(|(_, planet)| planet.clone()),
        0,
      )))
    };
    let sun = orbiting("Sun", Vec3::zero(), 1.989e30, None);
    let earth = orbiting("Earth", Vec3::new(1.496e11, 0.0, 0.0), 5.972e24, Some(("Sun", &sun)));
    let moon = orbiting("Moon", Vec3::new(1.496e11, 0.0, 3.844e8), 7.35e22, Some(("Earth", &earth)));
    assert_eq!(sun.read().unwrap().acceleration(), Vec3::zero());
    // The Earth is bent toward the Sun, as hard as the Sun pulls at its distance.
    let by_sun = earth.read().unwrap().acceleration();
    assert!(
      (by_sun.x + G_CONST * 1.989e30 / 1.496e11_f64.powi(2)).abs() < 1e-9,
      "{by_sun:?}"
    );
    // The moon is bent toward the Earth, as hard as it pulls at the moon's
    // distance, and toward the Sun with the Earth.
    let bend = moon.read().unwrap().acceleration();
    assert!((bend.z + G_CONST * 5.972e24 / 3.844e8_f64.powi(2)).abs() < 1e-9, "{bend:?}");
    assert!((bend.x - by_sun.x).abs() < 1e-12, "{bend:?}");
  }

  /// A planet set straight above its primary has no orbit to follow: it
  /// stays put rather than going NaN (Corvus Crest in Salif did).
  #[test_log::test]
  fn a_planet_above_its_primary_stays_finite() {
    let sun = Arc::new(RwLock::new(Planet::new(
      String::from("Sun"),
      Vec3::zero(),
      String::from("yellow"),
      6.96e8,
      1.989e30,
      None,
      &None,
      0,
    )));
    let mut planet = Planet::new(
      String::from("Above"),
      Vec3::new(0.0, 1e9, 0.0),
      String::from("blue"),
      6.371e6,
      5.97e24,
      Some("Sun".to_string()),
      &Some(Arc::clone(&sun)),
      1,
    );
    planet.update();
    assert_eq!(planet.get_position(), Vec3::new(0.0, 1e9, 0.0));
    assert_eq!(planet.get_velocity(), Vec3::zero());
  }

  #[test_log::test]
  fn test_planet_update() {
    const TARGET_DISTANCE: f64 = 1_000_000_000.0;

    let _ = pretty_env_logger::try_init();
    // Create a primary (Sun) for the planet
    let sun = Arc::new(RwLock::new(Planet::new(
      String::from("Sun"),
      Vec3::zero(),
      String::from("yellow"),
      6.96e8,
      1.989e30,
      None,
      &None,
      0,
    )));

    let mut planet = Planet::new(
      String::from("Earth"),
      Vec3::new(TARGET_DISTANCE, 0.0, 0.0),
      String::from("blue"),
      6.371e6,
      5.97e24,
      Some("Sun".to_string()),
      &Some(Arc::clone(&sun)),
      1,
    );

    // Initial position and velocity
    let initial_position = planet.get_position();
    let initial_velocity = planet.get_velocity();

    // Update the planet
    planet.update();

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
    planet.update();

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
    let sun_position = sun.read().unwrap().get_position();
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
    let position_velocity_dot = (planet.get_position() - sun.read().unwrap().get_position()).dot(planet.get_velocity());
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
