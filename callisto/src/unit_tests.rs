/*!
 * Tests that drive a player's game directly, without a socket: one request in, one reply and the
 * resulting game state out. The tests that start a real server and talk to it over a WebSocket are
 * in `tests/webserver.rs`, and tests of a single module live in that module.
 */

use pretty_env_logger;
use std::collections::HashMap;

use cgmath::{assert_relative_eq, assert_ulps_eq, Zero};
use std::sync::Arc;
use test_log::test;

use assert_json_diff::assert_json_eq;
use serde_json::json;

/// An entities value as a client receives it, less what the server works out
/// for display as it sends it (the gravity on each ship, and where each will
/// be next turn): those have their own tests, and these compare game state.
fn sent_state<T: serde::Serialize>(entities: &T) -> serde_json::Value {
  let mut value = serde_json::to_value(entities).unwrap();
  if let Some(map) = value.as_object_mut() {
    map.remove("gravity");
    map.remove("next_turn");
    map.remove("collisions");
  }
  value
}

use crate::action::ShipAction;
use crate::entity::G;
use crate::entity::{Entities, Entity, Vec3, DEFAULT_ACCEL_DURATION, DELTA_TIME_F64};
use crate::limits::{MAX_PLANETS, MAX_PLAN_OPERATIONS, MAX_SHIP_ACTIONS};
use crate::list_local_or_cloud_dir;
use crate::payloads::{AddPlanetMsg, AddShipMsg, EffectMsg, MessageCategory, SetPilotActions, EMPTY_FIRE_ACTIONS_MSG};

/// A design's software, and what a fresh ship of it is running, for the ship
/// JSON these tests compare against.
///
/// Read from the templates rather than written out: these tests are about
/// adding ships, fighting and missiles, and should not have to be edited
/// every time a design's loadout is corrected against the book.
fn software_of(design: &str) -> serde_json::Value {
  let templates = crate::ship::get_ship_templates_snapshot();
  serde_json::to_value(&templates.get(design).unwrap().software).unwrap()
}

/// A design's ship fresh from the yard.
fn fresh(design: &str) -> crate::ship::Ship {
  let templates = crate::ship::get_ship_templates_snapshot();
  let template = templates.get(design).unwrap().clone();
  crate::ship::Ship::new("probe".to_string(), Vec3::zero(), Vec3::zero(), &template, None, None)
}

/// What a design's stores hold when it is fresh from the yard: what its
/// mounts cannot.
fn magazine_of(design: &str) -> serde_json::Value {
  serde_json::to_value(fresh(design).magazine).unwrap()
}

/// What each of a design's mounts holds when it is fresh from the yard.
fn loaded_of(design: &str) -> serde_json::Value {
  serde_json::to_value(&fresh(design).loaded).unwrap()
}

/// A default crew's gunnery: one gunner per mount, unskilled.
///
/// A ship nobody wrote a crew for is crewed by people whose names we do not
/// know, so every mount has someone at it -- which is what lets an empty
/// seat mean something when a scenario does leave one.
fn gunnery_of(design: &str) -> serde_json::Value {
  let templates = crate::ship::get_ship_templates_snapshot();
  let mounts = templates.get(design).unwrap().weapons.len();
  serde_json::to_value(vec![0u8; mounts]).unwrap()
}

/// The same, for what such a ship has running when it arrives.
fn software_running_of(design: &str) -> serde_json::Value {
  let templates = crate::ship::get_ship_templates_snapshot();
  let template = templates.get(design).unwrap().clone();
  let ship = crate::ship::Ship::new("probe".to_string(), Vec3::zero(), Vec3::zero(), &template, None, None);
  serde_json::to_value(&ship.software_running).unwrap()
}

use crate::server::{Dice, Server};
use crate::ship::{BaySize, ShipDesignTemplate, ShipSystem, Weapon, WeaponMount, WeaponType};

/// A game with nothing in it and fixed dice.
async fn setup_test_with_server() -> Server {
  let _ = pretty_env_logger::try_init();
  crate::ship::config_test_ship_templates().await;

  Server::new("test", "").await.with_dice(Dice::Fixed)
}

/// The game's world as JSON text.
fn entities_json(server: &Server) -> String {
  serde_json::to_string(&*server.world().unwrap()).unwrap()
}

/**
 * Test that we can get a response to a get request when the entities state is empty (so the response is very simple)
 */
#[test(tokio::test)]
async fn test_simple_get() {
  let server = setup_test_with_server().await;
  let body = entities_json(&server);
  assert_eq!(
    body,
    r#"{"metadata":{"name":"","description":"","owner":""},"filename":"","round":1,"ships":[],"missiles":[],"planets":[],"actions":[]}"#
  );
}

/**
 * Test that we can add a ship to the server and get it back.
 */
#[test_log::test(tokio::test)]
async fn test_add_ship() {
  let server = setup_test_with_server().await;
  let ship = r#"{"name":"ship1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"design":"Buccaneer","current_hull":160,
         "current_armor":5,
         "current_power":300,
         "current_maneuver":3,
         "current_jump":2,
         "current_fuel":81,
         "current_crew":11,
         "current_computer": 5,
         "current_sensors": "Improved",
         "active_weapons": [true, true, true, true]
        }"#;

  let message: AddShipMsg = serde_json::from_str(ship).unwrap();
  let response = server.add_ship(message).unwrap();

  assert_eq!(response, "Add ship action executed");

  let response = entities_json(&server);
  let entities = serde_json::from_str::<Entities>(response.as_str()).unwrap();
  let compare = json!({"metadata":{"name":"","description":"","owner":""},"filename":"","round":1,"ships":[{"name":"ship1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"plan":[[[0.0,0.0,0.0],50000]],
        "design":"Buccaneer", "current_hull":160, "current_armor":5, "current_power":300,
        "current_maneuver":3, "current_jump":2, "current_fuel":81, "current_crew":11,
        "current_computer": 5, "current_sensors": "Improved", "active_weapons": [true, true, true, true],
        "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
        "magazine": magazine_of("Buccaneer"),
   "loaded": loaded_of("Buccaneer"),
        "dodge_thrust":0,
        "assist_gunners":false,
        "can_jump":false,
        "sensor_locks": [],
        "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        "software": software_of("Buccaneer"),
        "software_running": software_running_of("Buccaneer")
        }],
        "missiles":[],"planets":[],"actions":[]});

  assert_json_eq!(sent_state(&entities), compare);
}

/*
 * Test that we can add a ship, a planet, and a missile to the server and get them back.
 */
#[test(tokio::test)]
async fn test_add_planet_ship() {
  let server = setup_test_with_server().await;

  let ship =
    r#"{"name":"ship1","position":[0,2000,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let ship = r#"{"name":"ship2","position":[10000.0,10000.0,10000.0],"velocity":[10000.0,0.0,0.0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let response = entities_json(&server);

  let entities = serde_json::from_str::<Entities>(response.as_str()).unwrap();
  let compare = json!({"metadata":{"name":"","description":"","owner":""},"filename":"","round":1,"ships":[
        {"name":"ship1","position":[0.0,2000.0,0.0],"velocity":[0.0,0.0,0.0],
         "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
         "current_hull":160,
         "current_armor":5,
         "current_power":300,
         "current_maneuver":3,
         "current_jump":2,
         "current_fuel":81,
         "current_crew":11,
         "current_sensors": "Improved",
         "current_computer": 5,
         "active_weapons": [true, true, true, true],
         "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
         "magazine": magazine_of("Buccaneer"),
   "loaded": loaded_of("Buccaneer"),
         "dodge_thrust":0,
         "assist_gunners":false,
         "can_jump":false,
         "sensor_locks": [],
         "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
         "software": software_of("Buccaneer"),
         "software_running": software_running_of("Buccaneer")
        },
        {"name":"ship2","position":[10000.0,10000.0,10000.0],"velocity":[10000.0,0.0,0.0],
         "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
         "current_hull":160,
         "current_armor":5,
         "current_power":300,
         "current_maneuver":3,
         "current_jump":2,
         "current_fuel":81,
         "current_crew":11,
         "current_sensors": "Improved",
         "current_computer": 5,
         "active_weapons": [true, true, true, true],
         "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
         "magazine": magazine_of("Buccaneer"),
   "loaded": loaded_of("Buccaneer"),
         "dodge_thrust":0,
         "assist_gunners":false,
         "can_jump":false,
         "sensor_locks": [],
         "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
         "software": software_of("Buccaneer"),
         "software_running": software_running_of("Buccaneer")
        }],
          "missiles":[],
          "planets":[],
          "actions":[]});

  assert_json_eq!(sent_state(&entities), compare);

  let planet = r#"{"name":"planet1","position":[0,0,0],"color":"red","radius":1.5e6,"mass":3e24}"#;
  let response = server
    .world()
    .unwrap()
    .place_planet(serde_json::from_str(planet).unwrap())
    .unwrap();
  assert_eq!(response, "Add planet action executed");

  let response = entities_json(&server);
  let result = serde_json::from_str::<Entities>(response.as_str()).unwrap();

  let compare = json!({"metadata":{"name":"","description":"","owner":""},"filename":"","round":1,"planets":[
  {"name":"planet1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],
    "color":"red","radius":1.5e6,"mass":3e24,"visual_effects":[],
    "gravity_radius_1":4_518_071.527_468_022,
    "gravity_radius_05":6_389_518.029_917_002,
    "gravity_radius_025": 9_036_143.054_936_044,
    "gravity_radius_2": 3_194_759.014_958_501}],
  "missiles":[],
  "actions":[],
  "ships":[
      {"name":"ship1","position":[0.0,2000.0,0.0],"velocity":[0.0,0.0,0.0],
       "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
       "current_hull":160,
       "current_armor":5,
       "current_power":300,
       "current_maneuver":3,
       "current_jump":2,
       "current_fuel":81,
       "current_crew":11,
       "current_sensors": "Improved",
       "current_computer": 5,
       "active_weapons": [true, true, true, true],
       "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
       "magazine": magazine_of("Buccaneer"),
   "loaded": loaded_of("Buccaneer"),
       "dodge_thrust":0,
       "assist_gunners":false,
       "can_jump":false,
       "sensor_locks": [],
       "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
       "software": software_of("Buccaneer"),
       "software_running": software_running_of("Buccaneer")
      },
      {"name":"ship2","position":[10000.0,10000.0,10000.0],"velocity":[10000.0,0.0,0.0],
       "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
       "current_hull":160,
       "current_armor":5,
       "current_power":300,
       "current_maneuver":3,
       "current_jump":2,
       "current_fuel":81,
       "current_crew":11,
       "current_sensors": "Improved",
       "current_computer": 5,
       "active_weapons": [true, true, true, true],
       "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
       "magazine": magazine_of("Buccaneer"),
   "loaded": loaded_of("Buccaneer"),
       "dodge_thrust":0,
       "assist_gunners":false,
       "can_jump":false,
       "sensor_locks": [],
       "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
       "software": software_of("Buccaneer"),
       "software_running": software_running_of("Buccaneer")
      }]});

  assert_json_eq!(sent_state(&result), compare);

  let planet =
    r#"{"name":"planet2","position":[1000000,0,0],"primary":"planet1", "color":"red","radius":1.5e6,"mass":1e23}"#;
  let response = server
    .world()
    .unwrap()
    .place_planet(serde_json::from_str(planet).unwrap())
    .unwrap();
  assert_eq!(response, "Add planet action executed");

  let entities = entities_json(&server);

  let start = serde_json::from_str::<Entities>(entities.as_str()).unwrap();
  let compare = json!({"metadata":{"name":"","description":"","owner":""},"filename":"","round":1,"missiles":[],
  "actions":[],
  "planets":[
  {"name":"planet1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],
      "color":"red","radius":1.5e6,"mass":3e24,"visual_effects":[],
      "gravity_radius_1":4_518_071.527_468_022,
      "gravity_radius_05":6_389_518.029_917_002,
      "gravity_radius_025": 9_036_143.054_936_044,
      "gravity_radius_2": 3_194_759.014_958_501},
  {"name":"planet2","position":[1_000_000.0,0.0,0.0],"velocity":[0.0,0.0,14_148.851_543_499_915],
      "color":"red","radius":1.5e6,"mass":1e23,"primary":"planet1","visual_effects":[],
      "gravity_radius_025":1_649_766.461_344_038}],
  "ships":[
      {"name":"ship1","position":[0.0,2000.0,0.0],"velocity":[0.0,0.0,0.0],
       "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
       "current_hull":160,
       "current_armor":5,
       "current_power":300,
       "current_maneuver":3,
       "current_jump":2,
       "current_fuel":81,
       "current_crew":11,
       "current_sensors": "Improved",
       "current_computer": 5,
       "active_weapons": [true, true, true, true],
       "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
       "magazine": magazine_of("Buccaneer"),
   "loaded": loaded_of("Buccaneer"),
       "dodge_thrust":0,
       "assist_gunners":false,
       "can_jump":false,
       "sensor_locks": [],
       "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
       "software": software_of("Buccaneer"),
       "software_running": software_running_of("Buccaneer")
      },
      {"name":"ship2","position":[10000.0,10000.0,10000.0],"velocity":[10000.0,0.0,0.0],
       "plan":[[[0.0,0.0,0.0],50000]],"design":"Buccaneer",
       "current_hull":160,
       "current_armor":5,
       "current_power":300,
       "current_maneuver":3,
       "current_jump":2,
       "current_fuel":81,
       "current_crew":11,
       "current_sensors": "Improved",
       "current_computer": 5,
       "active_weapons": [true, true, true, true],
       "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Buccaneer")},
       "magazine": magazine_of("Buccaneer"),
   "loaded": loaded_of("Buccaneer"),
       "dodge_thrust":0,
       "assist_gunners":false,
       "can_jump":false,
       "sensor_locks": [],
       "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
       "software": software_of("Buccaneer"),
       "software_running": software_running_of("Buccaneer")
      }]});

  assert_json_eq!(sent_state(&start), &compare);
}

/*
 * Test that planet mass can be deserialized from both JSON numbers and scientific notation strings
 */
#[test]
fn test_planet_mass_deserialize_scientific_notation() {
  // Test deserializing mass as a string in scientific notation
  let json_str = r#"{"name":"Earth","position":[0,0,0],"velocity":[0,0,0],"color":"blue","radius":6371000,"mass":"5.972e24","visual_effects":[]}"#;
  let result: Result<crate::planet::Planet, _> = serde_json::from_str(json_str);
  assert!(result.is_ok(), "Failed to deserialize mass in scientific notation string");
  let planet = result.unwrap();
  assert_eq!(planet.mass.to_bits(), 5.972e24_f64.to_bits());
}

#[test]
fn test_planet_mass_deserialize_number() {
  // Test deserializing mass as a JSON number
  let json_str = r#"{"name":"Earth","position":[0,0,0],"velocity":[0,0,0],"color":"blue","radius":6371000,"mass":5.972e24,"visual_effects":[]}"#;
  let result: Result<crate::planet::Planet, _> = serde_json::from_str(json_str);
  assert!(result.is_ok(), "Failed to deserialize mass as JSON number");
  let planet = result.unwrap();
  assert_eq!(planet.mass.to_bits(), 5.972e24_f64.to_bits());
}

/*
 * Test that creates a ship and then updates its position.
 */
#[test(tokio::test)]
async fn test_update_ship() {
  let server = setup_test_with_server().await;

  let ship =
    r#"{"name":"ship1","position":[0,0,0],"velocity":[1000,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Scenarios open with no contacts. This test is about combat, not
  // acquisition, so give every ship the contacts it needs to act.
  server.world().unwrap().establish_initial_contacts();

  server.world().unwrap().merge_actions(EMPTY_FIRE_ACTIONS_MSG).unwrap();
  let response = server.update().unwrap();
  assert_eq!(response, Vec::new());

  let response = entities_json(&server);
  let entities = serde_json::from_str::<Entities>(response.as_str()).unwrap();
  let ship = entities.ships.get("ship1").unwrap();
  assert_eq!(ship.get_position(), Vec3::new(1000.0 * DELTA_TIME_F64, 0.0, 0.0));
  assert_eq!(ship.get_velocity(), Vec3::new(1000.0, 0.0, 0.0));
}

/*
 * Test to create two ships, launch a missile, and advance the round and see the missile move.
 *
 */
#[test(tokio::test)]
async fn test_update_missile() {
  let server = setup_test_with_server().await;

  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[1000,0,0], "acceleration":[0,0,0], "design":"System Defense Boat","software":[]}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let ship2 = r#"{"name":"ship2","position":[5000,0,5000],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"System Defense Boat","software":[]}"#;
  let response = server.add_ship(serde_json::from_str(ship2).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let fire_missile = json!([["ship1", [{"FireAction" :{"weapon_id": 1, "target": "ship2"}}]]]).to_string();
  // Scenarios open with no contacts. This test is about combat, not
  // acquisition, so give every ship the contacts it needs to act.
  server.world().unwrap().establish_initial_contacts();

  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&fire_missile).unwrap())
    .unwrap();
  let response = server.update().unwrap();

  let compare = json!([
      {"kind": "ShipImpact","target": "ship2","position": [5000.0, 0.0, 5000.0]}
  ]);

  assert_json_eq!(
    response
      .iter()
      .filter(|e| !matches!(e, EffectMsg::Message { .. }))
      .collect::<Vec<_>>(),
    compare
  );

  let entities = entities_json(&server);
  // The rack fired three of what it held.
  let mut fired_three = fresh("System Defense Boat").loaded;
  fired_three[1].missiles -= 3;
  let fired_three = serde_json::to_value(&fired_three).unwrap();
  let compare = json!(
        {"metadata":{"name":"","description":"","owner":""},"filename":"","round":2,"ships":[
            {"name":"ship1","position":[360_000.0,0.0,0.0],"velocity":[1000.0,0.0,0.0],
             "plan":[[[0.0,0.0,0.0],50000]],"design":"System Defense Boat",
             "current_hull":88,
             "current_armor":13,
             "current_power":240,
             "current_maneuver":9,
             "current_jump":0,
             "current_fuel":6,
             "current_crew":13,
             "current_sensors": "Improved",
             "current_computer": 35,
             "active_weapons": [true, true],
             "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("System Defense Boat")},
             // Three missiles away this round, and the rack shows it.
             "magazine": magazine_of("System Defense Boat"),
             "loaded": fired_three,
             "dodge_thrust":0,
             "assist_gunners":false,
             "can_jump":false,
             "held_still":true,
             "sensor_locks": [],
             "contacts": ["ship2"],
             "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            },
            {"name":"ship2","position":[5000.0,0.0,5000.0],"velocity":[0.0,0.0,0.0],
             "plan":[[[0.0,0.0,0.0],50000]],"design":"System Defense Boat",
             "current_hull":83,
             "current_armor":13,
             "current_power":240,
             "current_maneuver":9,
             "current_jump":0,
             "current_fuel":6,
             "current_crew":13,
             "current_sensors": "Improved",
             "current_computer": 35,
             "active_weapons": [true, true],
             "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("System Defense Boat")},
             "magazine": magazine_of("System Defense Boat"),
   "loaded": loaded_of("System Defense Boat"),
             "dodge_thrust":0,
             "assist_gunners":false,
             "can_jump":false,
             "under_fire":true,
             "held_still":true,
             "sensor_locks": [],
             "contacts": ["ship1"],
             "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
            }],
             "missiles":[],"planets":[],"actions":[["ship1", [{"FireAction" :{"weapon_id": 1, "target": "ship2"}}]]]});

  assert_json_eq!(
    sent_state(&serde_json::from_str::<Entities>(entities.as_str()).unwrap()),
    compare
  );
}

/*
 * Test that we can add a ship, then remove it, and test that the entities list is empty.
 */
#[test(tokio::test)]
async fn test_remove_ship() {
  let server = setup_test_with_server().await;

  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let response = server.world().unwrap().remove("ship1").unwrap();
  assert_eq!(response, "Remove action executed");

  let entities = entities_json(&server);

  assert_eq!(
    entities,
    r#"{"metadata":{"name":"","description":"","owner":""},"filename":"","round":1,"ships":[],"missiles":[],"planets":[],"actions":[]}"#
  );

  // Try remove with non-existent ship
  let response = server.world().unwrap().remove("ship2");
  assert!(response.is_err());
}

/**
 * Test that creates a ship entity, assigns an acceleration, and then gets all entities to check that the acceleration is properly set.
 */
#[test(tokio::test)]
async fn test_set_acceleration() {
  let server = setup_test_with_server().await;

  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let response = entities_json(&server);
  let entities = serde_json::from_str::<Entities>(response.as_str()).unwrap();

  let ship = entities.ships.get("ship1").unwrap();
  let flight_plan = &ship.plan;
  assert_eq!(flight_plan.first().0, [0.0, 0.0, 0.0].into());
  assert_eq!(flight_plan.first().1, DEFAULT_ACCEL_DURATION);
  assert!(!flight_plan.has_second());

  let response = server
    .world()
    .unwrap()
    .set_plan(&serde_json::from_str(r#"{"name":"ship1","plan":[[[1,2,2],50000]]}"#).unwrap());
  assert!(response.is_ok());

  let response = entities_json(&server);
  let entities = serde_json::from_str::<Entities>(response.as_str()).unwrap();
  let ship = entities.ships.get("ship1").unwrap();
  let flight_plan = &ship.plan;
  assert_eq!(flight_plan.first().0, [1.0, 2.0, 2.0].into());
  assert_eq!(flight_plan.first().1, DEFAULT_ACCEL_DURATION);
  assert!(!flight_plan.has_second());
}

/**
 * Test that will compute a simple path and return it, checking if the simple computation is correct.
 */
#[test(tokio::test)]
async fn test_plot_course_basic() {
  let server = setup_test_with_server().await;

  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let path_request = r#"{"ship":"ship1","target":{"Point":[29430000,0,0]},"order":{"Navigate":{"standoff":0}}}"#;
  let plan = crate::helm::plot(&server.world().unwrap(), &serde_json::from_str(path_request).unwrap()).unwrap();

  assert_eq!(plan.path.len(), 8);
  assert_eq!(plan.path[0], Vec3::zero());
  assert_ulps_eq!(
    plan.path[1],
    Vec3 {
      x: 1_906_480.8,
      y: 0.0,
      z: 0.0
    },
    epsilon = 1e-4
  );
  assert_ulps_eq!(
    plan.path[2],
    Vec3 {
      x: 7_625_923.2,
      y: 0.0,
      z: 0.0
    },
    epsilon = 1e-4
  );
  assert_ulps_eq!(plan.end_velocity, Vec3::zero(), epsilon = 1e-7);
  let (a, t) = plan.course.plan.first().into();
  assert_ulps_eq!(a, Vec3 { x: 3.0, y: 0.0, z: 0.0 } * G, epsilon = 1e-7);
  assert_eq!(t, 1000);

  if let Some(accel) = plan.course.plan.second() {
    let (a, _t) = accel.into();
    assert_ulps_eq!(
      a,
      Vec3 {
        x: -3.0,
        y: 0.0,
        z: 0.0
      } * G,
      epsilon = 1e-7
    );
  } else {
    panic!("Expecting second acceleration.")
  }
  assert_eq!(t, 1000);
}

#[test(tokio::test)]
async fn test_plot_course_with_standoff() {
  let server = setup_test_with_server().await;

  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let request = r#"{"ship":"ship1","target":{"Point":[58842000,0,0]},"order":{"Navigate":{"standoff":60000}}}"#;
  let plan = crate::helm::plot(&server.world().unwrap(), &serde_json::from_str(request).unwrap()).unwrap();

  assert_eq!(plan.path.len(), 10);
  assert_eq!(plan.path[0], Vec3::zero());
  assert_relative_eq!(
    plan.path[1],
    Vec3 {
      x: 1_906_480.8,
      y: 0.0,
      z: 0.0
    },
    epsilon = 1e-5
  );
  assert_ulps_eq!(
    plan.path[2],
    Vec3 {
      x: 7_625_923.2,
      y: 0.0,
      z: 0.0
    },
    epsilon = 1e-4
  );
  assert_ulps_eq!(plan.end_velocity, Vec3::zero(), epsilon = 1e-5);
  let (a, t) = plan.course.plan.first().into();
  assert_ulps_eq!(a, Vec3 { x: 3.0, y: 0.0, z: 0.0 } * G, epsilon = 1e-5);
  assert_eq!(t, 1413);

  if let Some(accel) = plan.course.plan.second() {
    let (a, _t) = accel.into();
    assert_ulps_eq!(
      a,
      Vec3 {
        x: -3.0,
        y: 0.0,
        z: 0.0
      } * G,
      epsilon = 1e-7
    );
  } else {
    panic!("Expecting second acceleration.")
  }
  assert_eq!(t, 1413);
}

#[test(tokio::test)]
async fn test_exhausted_missile() {
  let server = setup_test_with_server().await;

  // Create two ships with one to fire at the other.
  let ship =
    r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"System Defense Boat"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Second ship starts just inside Distant: close enough to be detected, so the
  // salvo can be aimed at it, but far enough that the missiles cannot arrive in
  // the round they launch.
  let ship2 =
    r#"{"name":"ship2","position":[4.9e7,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(ship2).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Fire a missile
  let fire_actions = json!([["ship1", [{"FireAction" : {"weapon_id": 1, "target": "ship2"}}] ]]).to_string();
  // Scenarios open with no contacts. This test is about combat, not
  // acquisition, so give every ship the contacts it needs to act.
  server.world().unwrap().establish_initial_contacts();

  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&fire_actions).unwrap())
    .unwrap();
  let response = server.update().unwrap();

  // First round 3 missiles are launched due to triple turret
  assert_eq!(response.len(), 1);
  assert!(
    matches!(&response[0], EffectMsg::Message { .. } if response[0].rendered() == "ship1 launches 3 missile(s) at ship2."),
    "Round 0"
  );

  // Then undo those fire actions as we only want to do that in the first round.
  let fire_actions = json!([["ship1", [{"DeleteFireAction" : {"weapon_id": 1}}]]]).to_string();
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&fire_actions).unwrap())
    .unwrap();

  // Now put ship2 out of reach so the salvo can never catch it and has to burn
  // out. Re-adding under the same name moves the existing ship.
  //
  // This also covers a rule in its own right: the missiles keep flying even
  // though ship1 immediately loses sensor contact at that range. Every missile
  // in Callisto is smart and guides itself, so contact belongs to the ship that
  // fired, not to what it fired.
  let ship2_far =
    r#"{"name":"ship2","position":[1e10,0,1e10],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  server.add_ship(serde_json::from_str(ship2_far).unwrap()).unwrap();

  // The end of the next round is when the detection pass notices the range,
  // so that round reports the lost contact and nothing else. The missiles are
  // untouched by it.
  let response = server.update().unwrap();
  assert!(
    response
      .iter()
      .any(|e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains("lost sensor contact"))),
    "ship1 should lose contact once ship2 is beyond Distant: {response:#?}"
  );
  assert!(
    response
      .iter()
      .all(|e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains("lost sensor contact"))),
    "nothing else should happen this round: {response:#?}"
  );
  server.world().unwrap().merge_actions(EMPTY_FIRE_ACTIONS_MSG).unwrap();

  // Rounds 3 to 9: the missiles are still chasing a target they cannot reach.
  for round in 0..8 {
    let response = server.update().unwrap();
    assert_eq!(response, Vec::new(), "Round {round}");
    server.world().unwrap().merge_actions(EMPTY_FIRE_ACTIONS_MSG).unwrap();
  }

  // The triple turret's three missiles fly as one salvo.
  let salvoes: Vec<u16> = server
    .clone_entities()
    .unwrap()
    .missiles
    .values()
    .map(|missile| missile.count)
    .collect();
  assert_eq!(salvoes, vec![3], "one salvo of three in flight");

  // 9th round the salvo should exhaust itself, as one object.
  let response = server.update().unwrap();
  assert_eq!(
    response
      .iter()
      .filter(|e| matches!(e, EffectMsg::ExhaustedMissile { .. }))
      .count(),
    1,
    "Round 9"
  );
  assert!(server.clone_entities().unwrap().missiles.is_empty());
}

#[test(tokio::test)]
async fn test_destroy_ship() {
  let server = setup_test_with_server().await;

  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Make this a very weak ship
  let ship2 =
    r#"{"name":"ship2","position":[5e4,0,5e4],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Scout/Courier"}"#;
  let response = server.add_ship(serde_json::from_str(ship2).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Pummel the weak ship.
  let fire_actions = json!([["ship1", [
      {"FireAction" : {"weapon_id": 0, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 1, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 2, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 3, "target": "ship2"}},
  ]]])
  .to_string();

  // Scenarios open with no contacts. This test is about combat, not
  // acquisition, so give every ship the contacts it needs to act.
  server.world().unwrap().establish_initial_contacts();

  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&fire_actions).unwrap())
    .unwrap();
  let effects = server.update().unwrap();

  // For this test we don't worry about all the specific damage effects, but just check for messages related to
  // ship destruction.
  assert!(effects.contains(&EffectMsg::ShipDestroyed {
    position: Vec3::new(50000.0, 0.0, 50000.0)
  }));
  // The sentence leaves the ship as a placeholder now, so compare what a
  // player would read rather than the stored string.
  assert!(effects.iter().any(|e| matches!(
    e,
    EffectMsg::Message {
      category: MessageCategory::Destruction,
      ..
    }
  ) && e.rendered() == "ship2 destroyed."));
}

#[test(tokio::test)]
async fn test_called_shot() {
  let server = setup_test_with_server().await;

  // Gazelle class is a good test for this as it has 2 Particle Barbettes (likely to cause a crit) and 2 triple beams (also capable of called shots)
  // Give it a good gunner (skill 4) and sensor lock on ship2
  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle","software":[], "sensor_locks":["ship2"], "crew":{"gunnery":[7, 6, 6, 6]}}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Make this a big ship to reduce sustained damage crits.
  let ship2 = r#"{"name":"ship2","position":[5e4,0,5e4],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Midu Agasham","software":[]}"#;
  let response = server.add_ship(serde_json::from_str(ship2).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Pummel the weak ship.
  let fire_actions = json!([["ship1", [
      {"FireAction" : {"weapon_id": 0, "target": "ship2", "called_shot_system": Some(ShipSystem::Maneuver)}},
      {"FireAction" : {"weapon_id": 1, "target": "ship2", "called_shot_system": Some(ShipSystem::Maneuver)}},
      {"FireAction" : {"weapon_id": 2, "target": "ship2", "called_shot_system": Some(ShipSystem::Maneuver)}},
      {"FireAction" : {"weapon_id": 3, "target": "ship2", "called_shot_system": Some(ShipSystem::Maneuver)}}
  ]]])
  .to_string();

  // Fire the same called shots over several rounds and pool the results.
  //
  // This used to assert an exact crit count from a single round, which made it
  // a tripwire for the seeded RNG rather than a test of called shots: it broke
  // twice from unrelated changes -- point-defence batteries, then screens --
  // simply because those roll dice before these attacks resolve and shift the
  // stream.  Aggregating over rounds tests the property the feature actually
  // promises, which is that called shots concentrate criticals on the system
  // that was named.
  // Keep firing until the target dies, which it does after a handful of rounds
  // -- that is what caps the sample size here, not the loop bound.
  let mut by_system: HashMap<String, u32> = HashMap::new();
  let mut destroyed = false;
  for _ in 0..30 {
    if destroyed {
      break;
    }
    // Scenarios open with no contacts. This test is about combat, not
    // acquisition, so give every ship the contacts it needs to act.
    server.world().unwrap().establish_initial_contacts();

    server
      .world()
      .unwrap()
      .merge_actions(serde_json::from_str(&fire_actions).unwrap())
      .unwrap();
    let effects = server.update().unwrap();
    destroyed = effects
      .iter()
      .any(|e| matches!(e, EffectMsg::Message { .. } if e.rendered().contains("destroyed")));

    for effect in &effects {
      // "caused" messages are damage effects rather than crits.
      let EffectMsg::Message { content, .. } = effect else {
        continue;
      };
      if !content.contains("critical") || content.contains("caused") {
        continue;
      }
      // Messages read "ship2's maneuver critical hit (level 1) and ...".
      let Some(system) = content.split("'s ").nth(1).and_then(|rest| rest.split(" critical").next()) else {
        continue;
      };
      *by_system.entry(system.to_string()).or_default() += 1;
    }
  }

  let maneuver = by_system.get("maneuver").copied().unwrap_or(0);
  assert!(
    maneuver > 0,
    "called shots at the maneuver drive produced no maneuver criticals before the target died: {by_system:?}"
  );

  // Only the *primary* critical follows the called shot; criticals from
  // sustained damage are rolled against a random system, so other systems will
  // pick some up.  What the feature promises is that the named system takes
  // more than any other single one.
  let worst_other = by_system
    .iter()
    .filter(|(system, _)| system.as_str() != "maneuver")
    .map(|(_, count)| *count)
    .max()
    .unwrap_or(0);
  assert!(
    maneuver > worst_other,
    "called shots should make maneuver the most-hit system, but got {by_system:?}"
  );
}

#[test(tokio::test)]
async fn test_point_defense_battery_intercepts_missiles() {
  let server = setup_test_with_server().await;

  // The Midu Agasham's weapon 1 is a triple missile turret, so it launches
  // three missiles in one action.
  let attacker =
    r#"{"name":"attacker","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Midu Agasham"}"#;
  server.add_ship(serde_json::from_str(attacker).unwrap()).unwrap();

  // The Dragon carries a Type II point-defence battery (4D Intercept), which is
  // far more than three missiles on any roll.
  let defender = r#"{"name":"defender","position":[5e4,0,5e4],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"System Defence Boat - Dragon"}"#;
  server.add_ship(serde_json::from_str(defender).unwrap()).unwrap();

  // The Dragon carries Improved stealth, so it starts undetected and cannot be
  // fired on until someone finds it. Run one round to let the attacker's
  // detection pass acquire the contact; the fire action below then has
  // something to aim at.
  let mut found = false;
  for _ in 0..20 {
    server.update().unwrap();
    found = server
      .clone_entities()
      .unwrap()
      .ships
      .get("attacker")
      .unwrap()
      .contacts
      .iter()
      .any(|name| name == "defender");
    if found {
      break;
    }
  }
  assert!(found, "attacker should have found the stealthed Dragon within 20 rounds");

  // Note the defender queues no actions at all.  A battery is automatic, so it
  // must still defend in a round where its crew does nothing.
  let fire_actions = json!([["attacker", [{"FireAction" : {"weapon_id": 1, "target": "defender"}}]]]).to_string();
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&fire_actions).unwrap())
    .unwrap();
  let effects = server.update().unwrap();

  // One line for everything the defender's point defence stopped, with the
  // count, not a line a missile.
  let intercepted: Vec<String> = effects
    .iter()
    .filter(|e| matches!(e, EffectMsg::Message { .. }))
    .map(EffectMsg::rendered)
    .filter(|line| line.contains("destroyed by defender's point defence"))
    .collect();

  assert_eq!(intercepted.len(), 1, "one summary line: {effects:#?}");
  let count: u32 = intercepted[0]
    .split_whitespace()
    .next()
    .and_then(|n| n.parse().ok())
    .unwrap_or_else(|| panic!("the line leads with a count: {}", intercepted[0]));
  assert!(
    count > 0,
    "the Dragon's battery should have intercepted at least one missile: {effects:#?}"
  );
  // Its pool comfortably exceeds a three-missile salvo, so nothing should get
  // through to the hull.
  assert!(
    !effects.iter().any(|e| matches!(e, EffectMsg::ShipImpact { .. })),
    "no missile should have reached the defender: {effects:#?}"
  );
}

#[test(tokio::test)]
async fn test_big_fight() {
  let server = setup_test_with_server().await;

  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle","software":[]}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let ship2 = r#"{"name":"ship2","position":[5000,0,5000],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle","software":[]}"#;
  let response = server.add_ship(serde_json::from_str(ship2).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let fire_actions = json!([["ship1", [
      {"FireAction" : {"weapon_id": 0, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 1, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 2, "target": "ship2"}},
      {"FireAction" :{"weapon_id": 3, "target": "ship2"}},
  ]],
  ["ship2", [
      {"FireAction" : {"weapon_id": 0, "target": "ship1"}},
      {"FireAction" : {"weapon_id": 1, "target": "ship1"}},
      {"FireAction" : {"weapon_id": 2, "target": "ship1"}},
      {"FireAction" :{"weapon_id": 3, "target": "ship1"}},
  ]]]);

  // Scenarios open with no contacts. This test is about combat, not
  // acquisition, so give every ship the contacts it needs to act.
  server.world().unwrap().establish_initial_contacts();

  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&fire_actions.to_string()).unwrap())
    .unwrap();
  let mut effects = server.update().unwrap();

  let compare = json!([
      {"kind":"BeamHit","origin":[0.0,0.0,0.0],"position":[5000.0,0.0,5000.0]},
      {"kind":"BeamHit","origin":[0.0,0.0,0.0],"position":[5000.0,0.0,5000.0]},
      {"kind":"BeamHit","origin":[0.0,0.0,0.0],"position":[5000.0,0.0,5000.0]},
      {"kind":"BeamHit","origin":[5000.0,0.0,5000.0],"position":[0.0,0.0,0.0]},
      {"kind":"BeamHit","origin":[5000.0,0.0,5000.0],"position":[0.0,0.0,0.0]},
      {"kind":"BeamHit","origin":[5000.0,0.0,5000.0],"position":[0.0,0.0,0.0]},
      {"kind":"BeamHit","origin":[5000.0,0.0,5000.0],"position":[0.0,0.0,0.0]}
  ]);
  effects = effects
    .iter()
    .filter_map(|e| {
      if matches!(e, EffectMsg::Message { .. }) {
        None
      } else {
        Some(e.clone())
      }
    })
    .collect::<Vec<EffectMsg>>();

  effects.sort_by_key(|a| serde_json::to_string(a).unwrap());

  assert_json_eq!(
    effects
      .iter()
      .filter(|e| !matches!(e, EffectMsg::Message { .. }))
      .collect::<Vec<_>>(),
    compare
  );

  let entities = entities_json(&server);
  let compare = json!({"metadata":{"name":"","description":"","owner":""},"filename":"","round":2,"ships":[
  {"name":"ship1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],
   "plan":[[[0.0,0.0,0.0],50000]],"design":"Gazelle",
   "current_hull":86,"current_armor":3,
   "radiation_hull_lost":63,
   "current_power":570,"current_maneuver":4,
   "current_jump":5,"current_fuel":125,
   "current_crew":20,"current_computer": 20, "current_sensors":"Military",
   "active_weapons":[true,true,true,true],
   "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Gazelle")},
   "magazine": magazine_of("Gazelle"),
   "loaded": loaded_of("Gazelle"),
   "dodge_thrust":0,
   "assist_gunners":false,
   "can_jump":true,
   "under_fire":true,
   "held_still":true,
   "sensor_locks": [],
   "contacts": ["ship2"],
   "crit_level": [0, 0, 1, 0, 0, 0, 1, 1, 0, 1, 0],
  },
  {"name":"ship2","position":[5000.0,0.0,5000.0],"velocity":[0.0,0.0,0.0],
   "plan":[[[0.0,0.0,0.0],50000]],"design":"Gazelle",
   "current_hull":118,"current_armor":3,
   "radiation_hull_lost":30,
   "current_power":570,"current_maneuver":5,
   "current_jump":4,"current_fuel":130,
   "current_crew":20,"current_computer": 20, "current_sensors":"Military",
   "active_weapons":[true,true,true,true],
   "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Gazelle")},
   "magazine": magazine_of("Gazelle"),
   "loaded": loaded_of("Gazelle"),
   "dodge_thrust":0,
   "assist_gunners":false,
   "can_jump":true,
   "under_fire":true,
   "held_still":true,
   "sensor_locks": [],
   "contacts": ["ship1"],
   "crit_level": [0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0]
  }],
    "missiles":[],
    "planets":[],
    "actions":[["ship1", [
      {"FireAction" : {"weapon_id": 0, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 1, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 2, "target": "ship2"}},
      {"FireAction" :{"weapon_id": 3, "target": "ship2"}},
  ]],
  ["ship2", [
      {"FireAction" : {"weapon_id": 0, "target": "ship1"}},
      {"FireAction" : {"weapon_id": 1, "target": "ship1"}},
      {"FireAction" : {"weapon_id": 2, "target": "ship1"}},
      {"FireAction" :{"weapon_id": 3, "target": "ship1"}},
  ]]]});
  assert_json_eq!(
    sent_state(&serde_json::from_str::<Entities>(entities.as_str()).unwrap()),
    compare
  );
}

#[test(tokio::test)]
async fn test_fight_with_crew() {
  let server = setup_test_with_server().await;

  // Ship 1 has a capable crew.
  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle","software":[],
        "crew":{"pilot":3,"sensors":[],"engineers":[],"gunnery":[2, 2, 1, 1]}}"#;

  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Now have that capable crew do something.
  let crew_actions = r#"{"ship_name":"ship1","dodge_thrust":3,"assist_gunners":true}"#;
  let response = server
    .world()
    .unwrap()
    .set_pilot_actions(&serde_json::from_str(crew_actions).unwrap())
    .unwrap();

  assert_eq!(response, "Set crew action executed");

  // Ship 2 has no crew skills
  let ship2 = r#"{"name":"ship2","position":[5000,0,5000],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle","software":[]}"#;
  let response = server.add_ship(serde_json::from_str(ship2).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let fire_actions = json!([["ship1", [
      {"FireAction" : {"weapon_id": 0, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 1, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 2, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 3, "target": "ship2"}},
  ]],
  ["ship2", [
      {"FireAction" : {"weapon_id": 0, "target": "ship1"}},
      {"FireAction" : {"weapon_id": 1, "target": "ship1"}},
      {"FireAction" : {"weapon_id": 2, "target": "ship1"}},
      {"FireAction" : {"weapon_id": 3, "target": "ship1"}},
  ]]]);

  // Scenarios open with no contacts. This test is about combat, not
  // acquisition, so give every ship the contacts it needs to act.
  server.world().unwrap().establish_initial_contacts();

  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&fire_actions.to_string()).unwrap())
    .unwrap();
  let mut effects = server.update().unwrap();

  let compare = json!([
      {"kind":"BeamHit","origin":[0.0,0.0,0.0],"position":[5000.0,0.0,5000.0]},
      {"kind":"BeamHit","origin":[0.0,0.0,0.0],"position":[5000.0,0.0,5000.0]},
      {"kind":"BeamHit","origin":[0.0,0.0,0.0],"position":[5000.0,0.0,5000.0]},
      {"kind":"BeamHit","origin":[0.0,0.0,0.0],"position":[5000.0,0.0,5000.0]},
      {"kind":"BeamHit","origin":[5000.0,0.0,5000.0],"position":[0.0,0.0,0.0]}
  ]);

  effects = effects
    .iter()
    .filter_map(|e| {
      if matches!(e, EffectMsg::Message { .. }) {
        None
      } else {
        Some(e.clone())
      }
    })
    .collect::<Vec<EffectMsg>>();

  effects.sort_by_key(|a| serde_json::to_string(a).unwrap());

  assert_json_eq!(
    effects
      .iter()
      .filter(|e| !matches!(e, EffectMsg::Message { .. }))
      .collect::<Vec<_>>(),
    compare
  );

  let entities = entities_json(&server);
  let compare = json!({"metadata":{"name":"","description":"","owner":""},"filename":"","round":2,"ships":[
  {"name":"ship1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],
   "plan":[[[0.0,0.0,0.0],50000]],"design":"Gazelle",
   "current_hull":152,"current_armor":3,
   "current_power":570,"current_maneuver":5,
   "current_jump":5,"current_fuel":130,
   "current_crew":20,"current_computer": 20, "current_sensors":"Military",
   "active_weapons":[true,true,true,true],
   "crew":{"pilot":3,"sensors":[],"engineers":[],"gunnery":[2, 2, 1, 1]},
   // The pilot's order stands after the round it was given in: dodging three
   // attacks spends the allowance, not the order.
   "dodge_thrust":3,
   "assist_gunners":true,
   "can_jump":true,
   "under_fire":true,
   "sensor_locks": [],
   "contacts": ["ship2"],
   "crit_level": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
   "magazine": magazine_of("Gazelle"),
   "loaded": loaded_of("Gazelle")
  },
  {"name":"ship2","position":[5000.0,0.0,5000.0],"velocity":[0.0,0.0,0.0],
   "plan":[[[0.0,0.0,0.0],50000]],"design":"Gazelle",
   "current_hull":46,"current_armor":3,
   "radiation_hull_lost":99,
   "current_power":570,"current_maneuver":4,
   "current_jump":0,"current_fuel":128,
   "current_crew":20,"current_computer": 20, "current_sensors":"Military",
   "active_weapons":[true,false,false,true],
   "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery": gunnery_of("Gazelle")},
   "magazine": magazine_of("Gazelle"),
   "loaded": loaded_of("Gazelle"),
   "dodge_thrust":0,
   "assist_gunners":false,
   "can_jump":false,
   "under_fire":true,
   "held_still":true,
   "sensor_locks": [],
   "contacts": ["ship1"],
   "crit_level": [0, 0, 1, 3, 0, 0, 1, 1, 2, 1, 0]
  }],
    "missiles":[],
    "planets":[],
    "actions":[["ship1", [
      {"FireAction" : {"weapon_id": 0, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 1, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 2, "target": "ship2"}},
      {"FireAction" : {"weapon_id": 3, "target": "ship2"}},
  ]],
  ["ship2", [
      {"FireAction" : {"weapon_id": 0, "target": "ship1"}},
      {"FireAction" : {"weapon_id": 1, "target": "ship1"}},
      {"FireAction" : {"weapon_id": 2, "target": "ship1"}},
      {"FireAction" : {"weapon_id": 3, "target": "ship1"}},
  ]]]});
  assert_json_eq!(
    sent_state(&serde_json::from_str::<Entities>(entities.as_str()).unwrap()),
    compare
  );
}

#[test(tokio::test)]
async fn test_slugfest() {
  let server = setup_test_with_server().await;

  // Destroyer also has a professional crew! Though deployed nonsensically as missiles don't get benefit from gunner skill.
  // Boost weapon #10 as its firing a pules laser at the harrier. The particle bay (#0) has a veteran on it: a bay
  // takes DM-2 against a ship of 2,000 tons or less (High Guard p. 31), and this test is about massed fire, not that.
  let destroyer = r#"{"name":"Evil Destroyer","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Midu Agasham",
        "crew":{"pilot":3,"sensors":[],"engineers":[],"gunnery":[4, 2, 2, 2, 2, 1, 1, 1, 1, 1, 4, 1, 1, 1, 1]}}"#;

  let response = server.add_ship(serde_json::from_str(destroyer).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Destroyer pilot will aid gunners
  let crew_actions = r#"{"ship_name":"Evil Destroyer","assist_gunners":true}"#;
  let response = server
    .world()
    .unwrap()
    .set_pilot_actions(&serde_json::from_str(crew_actions).unwrap())
    .unwrap();
  assert_eq!(response, "Set crew action executed");

  // A Star Ray Interceptor rather than a Harrier: same 200-ton hull, same
  // armour, and two weapons in the same slots, but no stealth. This test is
  // about massed fire destroying a ship, and a stealth hull would start
  // undetected and simply never be shot at -- which the detection tests cover
  // in their own right.
  let interceptor = r#"{"name":"Interceptor","position":[5000,0,4000],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Star Ray Interceptor"}"#;
  let response = server.add_ship(serde_json::from_str(interceptor).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let buc1 =
    r#"{"name":"Buc1","position":[5000,0,5000],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(buc1).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let buc2 =
    r#"{"name":"Buc2","position":[4000,0,5000],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(buc2).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let fire_actions = json!([["Evil Destroyer", [
      {"FireAction" : {"weapon_id": 0, "target": "Interceptor"}},
      {"FireAction" : {"weapon_id": 1, "target": "Interceptor"}},
      {"FireAction" : {"weapon_id": 2, "target": "Buc1"}},
      {"FireAction" : {"weapon_id": 3, "target": "Buc1"}},
      {"FireAction" : {"weapon_id": 4, "target": "Buc2"}},
      {"FireAction" : {"weapon_id": 5, "target": "Buc2"}},
      {"FireAction" : {"weapon_id": 6, "target": "Buc2"}},
      {"FireAction" : {"weapon_id": 7, "target": "Buc1"}},
      {"FireAction" : {"weapon_id": 8, "target": "Buc1"}},
      {"FireAction" : {"weapon_id": 9, "target": "Buc1"}},
      {"FireAction" : {"weapon_id": 10, "target": "Interceptor"}},
      {"FireAction" : {"weapon_id": 11, "target": "Buc2"}},
      {"FireAction" : {"weapon_id": 12, "target": "Buc2"}},
      {"FireAction" : {"weapon_id": 13, "target": "Buc2"}},
      {"FireAction" : {"weapon_id": 14, "target": "Interceptor"}},
      ]],
  ["Interceptor", [
      {"FireAction" : {"weapon_id": 0, "target": "Evil Destroyer"}},
      {"FireAction" : {"weapon_id": 1, "target": "Evil Destroyer"}}]],
  ["Buc1", [
      {"FireAction" : {"weapon_id": 0, "target": "Evil Destroyer"}},
      {"FireAction" : {"weapon_id": 1, "target": "Evil Destroyer"}},
      {"FireAction" : {"weapon_id": 2, "target": "Evil Destroyer"}},
      {"FireAction" : {"weapon_id": 3, "target": "Evil Destroyer"}},
      ]],
  ["Buc2", [
      {"FireAction" : {"weapon_id": 0, "target": "Evil Destroyer"}},
      {"FireAction" : {"weapon_id": 1, "target": "Evil Destroyer"}},
      {"FireAction" : {"weapon_id": 2, "target": "Evil Destroyer"}},
      {"FireAction" : {"weapon_id": 3, "target": "Evil Destroyer"}},
      ]]
  ]);

  // Scenarios open with no contacts. This test is about combat, not
  // acquisition, so give every ship the contacts it needs to act.
  server.world().unwrap().establish_initial_contacts();

  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&fire_actions.to_string()).unwrap())
    .unwrap();
  let _response = server.update().unwrap();

  let response = entities_json(&server);
  let entities = serde_json::from_str::<Entities>(response.as_str()).unwrap();

  // Should only have 3 ships now as the Interceptor should have been destroyed
  assert_eq!(
    entities.ships.len(),
    3,
    "Was expecting only 3 ships to survive instead of {}",
    entities.ships.len()
  );
  assert!(
    !entities.ships.contains_key("Interceptor"),
    "Interceptor should have been destroyed."
  );
}

#[test(tokio::test)]
async fn test_get_entities() {
  let server = setup_test_with_server().await;

  // Test getting entities from an empty server
  let empty_entities = server.clone_entities().unwrap();
  assert!(empty_entities.ships.is_empty());
  assert!(empty_entities.planets.is_empty());
  assert!(empty_entities.missiles.is_empty());

  // Add a ship to the server
  let ship_name = "TestShip".to_string();
  let ship_position = Vec3::new(1.0, 2.0, 3.0);
  let ship_velocity = Vec3::new(4.0, 5.0, 6.0);
  server
    .add_ship(AddShipMsg {
      name: ship_name.clone(),
      position: ship_position,
      velocity: ship_velocity,
      design: ShipDesignTemplate::default().name.clone(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: None,
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    })
    .unwrap();

  // Add a planet to the server
  let planet_name = "TestPlanet".to_string();
  let planet_position = Vec3::new(10.0, 20.0, 30.0);
  let planet_color = "blue".to_string();
  server
    .world()
    .unwrap()
    .place_planet(AddPlanetMsg {
      name: planet_name.clone(),
      position: planet_position,
      color: planet_color.clone(),
      primary: None,
      radius: 6371e3,
      mass: 5.97e24,
      visual_effects: vec![],
    })
    .unwrap();

  // Test getting entities after adding a ship and a planet
  let entities = server.clone_entities().unwrap();

  // Check the ship
  assert_eq!(entities.ships.len(), 1);
  let ship = entities.ships.get(&ship_name).unwrap();
  assert_eq!(ship.get_name(), ship_name);
  assert_eq!(ship.get_position(), ship_position);
  assert_eq!(ship.get_velocity(), ship_velocity);

  // Check the planet
  assert_eq!(entities.planets.len(), 1);
  let planet = entities.planets.get(&planet_name).unwrap();
  assert_eq!(planet.get_name(), planet_name);
  assert_eq!(planet.get_position(), planet_position);
  assert_eq!(planet.color, planet_color);
  assert!(
    planet.visual_effects.is_empty(),
    "a quiet planet shows nothing: {:?}",
    planet.visual_effects
  );

  // Check that there are no missiles
  assert!(entities.missiles.is_empty());
}

// Test for get_designs in server.
#[test(tokio::test)]
async fn test_get_designs() {
  crate::ship::config_test_ship_templates().await;
  let designs = crate::ship::get_designs();
  assert!(!designs.is_empty());
  assert!(designs.contains_key("Buccaneer"));
}

#[test(tokio::test)]
async fn test_missile_impact_close() {
  let server = setup_test_with_server().await;

  // Add the firing ship
  let firing_ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"System Defense Boat","software":[]}"#;
  let response = server.add_ship(serde_json::from_str(firing_ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Add the target ship very close to the firing ship
  let target_ship = r#"{"name":"ship2","position":[1000,1000,1000],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"System Defense Boat","software":[]}"#;
  let response = server.add_ship(serde_json::from_str(target_ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Fire a missile within impact range.
  let fire_missile = json!([["ship1", [{"FireAction" : {"weapon_id": 1, "target": "ship2"}}]]]).to_string();
  // Scenarios open with no contacts. This test is about combat, not
  // acquisition, so give every ship the contacts it needs to act.
  server.world().unwrap().establish_initial_contacts();

  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&fire_missile).unwrap())
    .unwrap();
  let effects = server.update().unwrap();

  // Check for impact effect
  assert!(
    effects.iter().any(|e| matches!(e, EffectMsg::ShipImpact { .. })),
    "Expected ShipImpact effect, but got: {effects:?}"
  );

  // Ensure no ExhaustedMissile effect
  assert!(
    !effects.iter().any(|e| matches!(e, EffectMsg::ExhaustedMissile { .. })),
    "Unexpected ExhaustedMissile effect"
  );

  // Check that the target ship took damage
  let entities = entities_json(&server);
  let entities = serde_json::from_str::<Entities>(&entities).unwrap();
  let target_ship = entities.ships.get("ship2").unwrap();
  assert!(
    target_ship.get_current_hull_points() < target_ship.get_max_hull_points(),
    "Target ship should have taken damage"
  );

  // Add the target ship very close to the firing ship but not in impact range.
  let target_ship = r#"{"name":"ship2","position":[4000000,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"System Defense Boat","software":[]}"#;
  let response = server.add_ship(serde_json::from_str(target_ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Fire a missile that should get there in one round.
  let fire_missile = json!([["ship1", [{"FireAction" : {"weapon_id": 1, "target": "ship2"}}]]]).to_string();
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&fire_missile).unwrap())
    .unwrap();
  let effects = server.update().unwrap();

  // Check for impact effect
  assert!(
    effects.iter().any(|e| matches!(e, EffectMsg::ShipImpact { .. })),
    "Expected ShipImpact effect, but got: {effects:?}"
  );

  // Ensure no ExhaustedMissile effect
  assert!(
    !effects.iter().any(|e| matches!(e, EffectMsg::ExhaustedMissile { .. })),
    "Unexpected ExhaustedMissile effect"
  );

  // Check that the target ship took damage
  let entities = entities_json(&server);
  let entities = serde_json::from_str::<Entities>(&entities).unwrap();
  let target_ship = entities.ships.get("ship2").unwrap();
  assert!(
    target_ship.get_current_hull_points() < target_ship.get_max_hull_points(),
    "Target ship should have taken damage"
  );
}

#[test(tokio::test)]
async fn test_set_agility() {
  let server = setup_test_with_server().await;

  // Add a ship to the server
  let ship =
    r#"{"name":"agile_ship","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Set agility for the ship
  let mut agility_request = SetPilotActions::new("agile_ship");
  agility_request.dodge_thrust = Some(1);

  let result = server.world().unwrap().set_pilot_actions(&agility_request);
  assert!(result.is_ok());
  assert_eq!(result.unwrap(), "Set crew action executed");

  // Verify the ship's agility has been updated
  let entities = server.clone_entities().unwrap();
  let ship = entities.ships.get("agile_ship").unwrap();
  assert_eq!(ship.get_dodge_thrust(), 1);

  // Test setting agility with an invalid (too high) value
  let mut invalid_agility_request = SetPilotActions::new("agile_ship");
  invalid_agility_request.dodge_thrust = Some(11);

  let result = server.world().unwrap().set_pilot_actions(&invalid_agility_request);
  assert!(result.is_err());
  assert_eq!(result.unwrap_err(), "Thrust 11 exceeds max acceleration 3.".to_string());

  // Test setting agility for a non-existent ship
  let mut non_existent_ship_request = SetPilotActions::new("non_existent_ship");
  non_existent_ship_request.dodge_thrust = Some(1);

  let result = server.world().unwrap().set_pilot_actions(&non_existent_ship_request);
  assert!(result.is_err());
}

#[test(tokio::test)]
async fn test_set_pilot_actions_aid_gunner() {
  let server = setup_test_with_server().await;

  // Add a ship to the server
  let ship =
    r#"{"name":"test_ship","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  // Set crew actions for the ship, enabling aid_gunner
  let mut crew_actions = SetPilotActions::new("test_ship");
  crew_actions.assist_gunners = Some(true);

  let result = server.world().unwrap().set_pilot_actions(&crew_actions);
  assert!(result.is_ok());
  assert_eq!(result.unwrap(), "Set crew action executed");

  // Verify the ship's crew actions have been updated
  let entities = server.clone_entities().unwrap();
  let ship = entities.ships.get("test_ship").unwrap();
  assert!(ship.get_assist_gunners());

  // Now disable aid_gunner
  let mut crew_actions = SetPilotActions::new("test_ship");
  crew_actions.assist_gunners = Some(false);

  let result = server.world().unwrap().set_pilot_actions(&crew_actions);
  assert!(result.is_ok());
  assert_eq!(result.unwrap(), "Set crew action executed");

  // Verify the ship's crew actions have been updated
  let entities = server.clone_entities().unwrap();
  let ship = entities.ships.get("test_ship").unwrap();
  assert!(!ship.get_assist_gunners());

  // Verify you cannot assist_gunner if there isn't enough thrust
  let ship =
    r#"{"name":"slow_ship","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Free Trader"}"#;
  let response = server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let mut crew_actions = SetPilotActions::new("slow_ship");
  crew_actions.assist_gunners = Some(true);
  crew_actions.dodge_thrust = Some(1);

  let result = server.world().unwrap().set_pilot_actions(&crew_actions);
  assert!(result.is_err());
  assert_eq!(
    result.unwrap_err(),
    "No thrust available to reserve for assisting gunners".to_string()
  );

  // Test setting crew actions for a non-existent ship
  let mut non_existent_ship_actions = SetPilotActions::new("non_existent_ship");
  non_existent_ship_actions.assist_gunners = Some(true);

  let result = server.world().unwrap().set_pilot_actions(&non_existent_ship_actions);
  assert!(result.is_err());
}

#[test(tokio::test)]
async fn test_list_local_dir() {
  let directory_path = "./scenarios";
  // Call the function
  let result = list_local_or_cloud_dir(directory_path).await.unwrap();

  // Verify results
  assert!(result.len() > 2);
}

// ---------------------------------------------------------------------------
// Captain leadership tests
//
// These exercise `Entities::resolve_leadership`, the merge
// arms for `LeadershipCheck` / `ClearLeadershipCheck`, and the carry-over rule
// in `reset_actions`.  Where the deterministic test seed makes the dice
// predictable we rely on observed outcomes; otherwise we assert relationships.
// ---------------------------------------------------------------------------

// Helper: the captain's line for a ship, as the log reads it. The structured
// LeadershipAction effect is gone -- a captain's result is a message like any
// other now -- so these tests read the sentence, which is what a player has.
fn leadership_line(effects: &[EffectMsg], ship: &str) -> String {
  for e in effects {
    if let EffectMsg::Message {
      category: MessageCategory::Leadership,
      ship: subject,
      ..
    } = e
    {
      if subject.name == ship {
        return e.rendered();
      }
    }
  }
  panic!("No leadership message for {ship} in {effects:#?}");
}

// Helper: what the captain's line says was inspired, one entry per boost.
fn inspired(line: &str) -> Vec<String> {
  let Some(tail) = line.rsplit_once(": ") else {
    return vec![];
  };
  let tail = tail.1.trim_end_matches('.');
  if tail == "nothing to inspire" || tail.contains("inspires nothing") {
    return vec![];
  }
  tail.split(", ").map(str::to_string).collect()
}

// Helper: count `LeadershipCheck` actions queued for a given ship in
// `entities.actions`.
fn count_leadership_checks(entities: &Entities, ship: &str) -> usize {
  entities.actions.iter().find(|(s, _)| s == ship).map_or(0, |(_, list)| {
    list
      .iter()
      .filter(|a| matches!(a, crate::action::ShipAction::LeadershipCheck { .. }))
      .count()
  })
}

/// A captain who rolls and queues no boosts still sees the result. A failed
/// roll has nothing to assign, so this is how every failure used to vanish.
#[test(tokio::test)]
async fn test_leadership_roll_reported_without_boosts() {
  let server = setup_test_with_server().await;

  let ship1 = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle"}"#;
  server.add_ship(serde_json::from_str(ship1).unwrap()).unwrap();

  let captain_result = server
    .captain_action(&crate::payloads::CaptainActionMsg {
      ship_name: "ship1".to_string(),
    })
    .unwrap();
  let effects = server.update().unwrap();

  let line = leadership_line(&effects, "ship1");
  assert!(inspired(&line).is_empty(), "no boost should have been applied: {line}");
  // The roll the captain made is the one the line reports.
  if captain_result.points > 0 {
    assert!(line.contains(&format!("inspires {} task", captain_result.points)), "{line}");
  }
}

/// Captain rolls leadership with a couple of boosts. Verify that the
/// `LeadershipAction` effect is emitted and that — when N is positive —
/// boosts get applied (i.e., `boosts_applied` is non-empty and is a subset
/// of the queued boosts).
#[test(tokio::test)]
async fn test_leadership_check_success_path() {
  let server = setup_test_with_server().await;

  // ship1: a captain with leadership=4 firing two beam weapons.
  let ship1 = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle",
        "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery":[2,2,1,1],"leadership":4}}"#;
  server.add_ship(serde_json::from_str(ship1).unwrap()).unwrap();

  // ship2: a soft target so the fire action stays in the queue.
  let ship2 =
    r#"{"name":"ship2","position":[5000,0,5000],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle"}"#;
  server.add_ship(serde_json::from_str(ship2).unwrap()).unwrap();

  // Captain hits the "Captain Action" button — server rolls immediately.
  // Required before update; without it leadership_points stays 0.
  let captain_result = server
    .captain_action(&crate::payloads::CaptainActionMsg {
      ship_name: "ship1".to_string(),
    })
    .unwrap();

  // Queue two fire actions and a LeadershipCheck pointing at both of them.
  let actions = json!([["ship1", [
      {"FireAction": {"weapon_id": 0, "target": "ship2"}},
      {"FireAction": {"weapon_id": 1, "target": "ship2"}},
      {"LeadershipCheck": {"boosts": [
          {"Fire": {"ship": "ship1", "weapon_id": 0}},
          {"Fire": {"ship": "ship1", "weapon_id": 1}}
      ]}}
  ]]]);

  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&actions.to_string()).unwrap())
    .unwrap();
  let effects = server.update().unwrap();

  // Verify the captain's line rode out and matches the rolled value.
  let line = leadership_line(&effects, "ship1");
  let points = captain_result.points;
  let applied = inspired(&line);

  // points = 2d6 + 4 - 8 = 2d6 - 4. With a deterministic seed the value is
  // fixed; assert it lies in the legal range and matches the truncation rule.
  assert!(
    (-2..=8).contains(&points),
    "leadership points {points} outside legal 2d6-4 range"
  );

  let take = usize::try_from(points.max(0)).unwrap_or(0);
  // Both queued boost targets are live (matching FireAction in queue), so
  // `applied.len()` should be exactly `min(take, 2)`.
  assert_eq!(
    applied.len(),
    take.min(2),
    "applied {} != min(take={take}, queued=2)",
    applied.len()
  );
  // The line names what was inspired, so the queued set is checked by what it
  // says rather than by the wire form it used to carry.
  for entry in &applied {
    assert!(
      entry == "the gunner on mount 1" || entry == "the gunner on mount 2",
      "applied boost {entry:?} not in queued set"
    );
  }
}

/// Boost-target truncation: with 5 queued boosts and N points, only the
/// first `max(0, N)` survive, in the order the captain gave them: the list is
/// the captain's priorities. Queued here out of any natural order, so a sort
/// would show.
#[test(tokio::test)]
async fn test_leadership_check_truncates_when_n_below_count() {
  use crate::action::BoostTarget;

  let server = setup_test_with_server().await;

  // Captain ship with no leadership skill.
  let ship1 = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle",
        "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery":[1,1,1,1],"leadership":6}}"#;
  server.add_ship(serde_json::from_str(ship1).unwrap()).unwrap();

  let ship2 =
    r#"{"name":"ship2","position":[5000,0,5000],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle"}"#;
  server.add_ship(serde_json::from_str(ship2).unwrap()).unwrap();

  // A strong captain, so the roll inspires some but rarely all five.
  let points = server
    .captain_action(&crate::payloads::CaptainActionMsg {
      ship_name: "ship1".to_string(),
    })
    .unwrap()
    .points;

  // Queue 4 fire actions on different weapons + a sensor lock so that we have
  // 5 live targetable actions. Then a LeadershipCheck listing all 5 boosts.
  let actions = json!([["ship1", [
      {"FireAction": {"weapon_id": 0, "target": "ship2"}},
      {"FireAction": {"weapon_id": 1, "target": "ship2"}},
      {"FireAction": {"weapon_id": 2, "target": "ship2"}},
      {"FireAction": {"weapon_id": 3, "target": "ship2"}},
      {"SensorLock": {"target": "ship2"}},
      {"LeadershipCheck": {"boosts": [
          {"Sensor": {"ship": "ship1"}},
          {"Fire": {"ship": "ship1", "weapon_id": 3}},
          {"Fire": {"ship": "ship1", "weapon_id": 1}},
          {"Fire": {"ship": "ship1", "weapon_id": 0}},
          {"Fire": {"ship": "ship1", "weapon_id": 2}}
      ]}}
  ]]]);

  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&actions.to_string()).unwrap())
    .unwrap();
  let effects = server.update().unwrap();

  let line = leadership_line(&effects, "ship1");
  let applied = inspired(&line);
  let take = usize::try_from(points.max(0)).unwrap_or(0).min(5);
  assert_eq!(applied.len(), take, "{points} points inspire {take} of the 5 boosts");

  // Whatever survived must be a prefix of the list as queued.
  let queued = [
    BoostTarget::Sensor {
      ship: "ship1".to_string(),
      operator: 0,
    },
    BoostTarget::Fire {
      ship: "ship1".to_string(),
      weapon_id: 3,
    },
    BoostTarget::Fire {
      ship: "ship1".to_string(),
      weapon_id: 1,
    },
    BoostTarget::Fire {
      ship: "ship1".to_string(),
      weapon_id: 0,
    },
    BoostTarget::Fire {
      ship: "ship1".to_string(),
      weapon_id: 2,
    },
  ];
  let expected_prefix: Vec<String> = queued.iter().take(applied.len()).map(crate::action::describe_boost).collect();
  assert_eq!(
    applied, expected_prefix,
    "applied boosts are not the first of the captain's list"
  );
}

/// Boost whose target action does not exist in the queue must be dropped
/// when leadership is resolved.
#[test(tokio::test)]
async fn test_leadership_drops_dead_target_boost() {
  let server = setup_test_with_server().await;

  // Capable captain so N is likely positive.
  let ship1 = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle",
        "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery":[2,2,1,1],"leadership":6}}"#;
  server.add_ship(serde_json::from_str(ship1).unwrap()).unwrap();

  let ship2 =
    r#"{"name":"ship2","position":[5000,0,5000],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Gazelle"}"#;
  server.add_ship(serde_json::from_str(ship2).unwrap()).unwrap();

  // Queue ONE live fire action (weapon_id 0). LeadershipCheck lists boosts for
  // a non-existent fire action (weapon_id 99) — that one should be dropped.
  let actions = json!([["ship1", [
      {"FireAction": {"weapon_id": 0, "target": "ship2"}},
      {"LeadershipCheck": {"boosts": [
          {"Fire": {"ship": "ship1", "weapon_id": 0}},
          {"Fire": {"ship": "ship1", "weapon_id": 99}}
      ]}}
  ]]]);

  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&actions.to_string()).unwrap())
    .unwrap();
  let effects = server.update().unwrap();

  let line = leadership_line(&effects, "ship1");

  // The dead-target boost (mount #99) must not be among those inspired.
  assert!(!line.contains("mount 100"), "dead-target boost survived: {line}");
}

/// `merge` for two `LeadershipCheck` actions on the same ship: only the
/// second one survives in `entities.actions`.
#[test(tokio::test)]
async fn test_merge_replaces_prior_leadership_check() {
  let server = setup_test_with_server().await;

  let ship1 = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  server.add_ship(serde_json::from_str(ship1).unwrap()).unwrap();

  // First LeadershipCheck with boost A (weapon 0).
  let first = json!([["ship1", [
      {"LeadershipCheck": {"boosts": [
          {"Fire": {"ship": "ship1", "weapon_id": 0}}
      ]}}
  ]]]);
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&first.to_string()).unwrap())
    .unwrap();

  // Second LeadershipCheck with boost B (weapon 1).
  let second = json!([["ship1", [
      {"LeadershipCheck": {"boosts": [
          {"Fire": {"ship": "ship1", "weapon_id": 1}}
      ]}}
  ]]]);
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&second.to_string()).unwrap())
    .unwrap();

  let entities = server.clone_entities().unwrap();
  assert_eq!(
    count_leadership_checks(&entities, "ship1"),
    1,
    "expected exactly one LeadershipCheck after merge"
  );

  // Verify it's the second one (boosts contains weapon_id 1, not 0).
  let lc = entities
    .actions
    .iter()
    .find(|(s, _)| s == "ship1")
    .unwrap()
    .1
    .iter()
    .find_map(|a| match a {
      crate::action::ShipAction::LeadershipCheck { boosts } => Some(boosts.clone()),
      _ => None,
    })
    .unwrap();
  assert_eq!(lc.len(), 1);
  assert!(
    matches!(&lc[0], crate::action::BoostTarget::Fire { weapon_id, .. } if *weapon_id == 1),
    "merge kept wrong LeadershipCheck: {lc:?}"
  );
}

/// `ClearLeadershipCheck` strips a queued `LeadershipCheck` without replacing it.
#[test(tokio::test)]
async fn test_clear_leadership_check_strips() {
  let server = setup_test_with_server().await;

  let ship1 = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer"}"#;
  server.add_ship(serde_json::from_str(ship1).unwrap()).unwrap();

  let queue = json!([["ship1", [
      {"LeadershipCheck": {"boosts": [
          {"Fire": {"ship": "ship1", "weapon_id": 0}}
      ]}}
  ]]]);
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&queue.to_string()).unwrap())
    .unwrap();
  assert_eq!(count_leadership_checks(&server.clone_entities().unwrap(), "ship1"), 1);

  // Anti-action wipes it.
  let clear = json!([["ship1", ["ClearLeadershipCheck"]]]);
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&clear.to_string()).unwrap())
    .unwrap();
  assert_eq!(
    count_leadership_checks(&server.clone_entities().unwrap(), "ship1"),
    0,
    "ClearLeadershipCheck should have stripped the queued LeadershipCheck"
  );
}

/// `reset_actions` (run at end of `update()`) strips `LeadershipCheck` so it
/// doesn't carry over to the next turn.
#[test(tokio::test)]
async fn test_reset_actions_strips_leadership_check() {
  let server = setup_test_with_server().await;

  let ship1 = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "acceleration":[0,0,0], "design":"Buccaneer",
        "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery":[0,0,0,0],"leadership":2}}"#;
  server.add_ship(serde_json::from_str(ship1).unwrap()).unwrap();

  let queue = json!([["ship1", [
      {"LeadershipCheck": {"boosts": []}}
  ]]]);
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&queue.to_string()).unwrap())
    .unwrap();
  assert_eq!(count_leadership_checks(&server.clone_entities().unwrap(), "ship1"), 1);

  server.update().unwrap();

  // After update the LC is consumed. It must NOT persist into the next turn.
  assert_eq!(
    count_leadership_checks(&server.clone_entities().unwrap(), "ship1"),
    0,
    "reset_actions should have stripped LeadershipCheck after leadership is resolved"
  );
}

/// A scenario with one stock ship and one ship carrying its own armament.  The
/// Buccaneer design has four weapons; "Custom" below has two of its own.
const WEAPONS_SCENARIO: &str = r#"{
  "metadata": {"name": "Weapons", "description": "", "owner": "test@test.com"},
  "ships": [
    {"name":"Stock","position":[0,0,0],"velocity":[0,0,0],"plan":[[[0,0,0],50000]],"design":"Buccaneer"},
    {"name":"Custom","position":[0,0,0],"velocity":[0,0,0],"plan":[[[0,0,0],50000]],"design":"Buccaneer",
     "weapons":[{"kind":"Beam","mount":{"Turret":3}},{"kind":"Missile","mount":"FixedMount"}]}
  ]
}"#;

fn custom_armament() -> Vec<Weapon> {
  vec![
    Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 3),
    Weapon::single(WeaponType::Missile, WeaponMount::FixedMount),
  ]
}

/// An `AddShip` request may carry an explicit weapon list.  The ship then uses
/// that list instead of its design's, including for `active_weapons`, and the
/// list comes back out on the wire.
#[test(tokio::test)]
async fn test_add_ship_with_weapons() {
  let server = setup_test_with_server().await;

  let request = r#"{"name":"ship1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"design":"Buccaneer",
        "weapons":[{"kind":"Beam","mount":{"Turret":3}},{"kind":"Missile","mount":"FixedMount"}]}"#;
  let response = server.add_ship(serde_json::from_str(request).unwrap()).unwrap();
  assert_eq!(response, "Add ship action executed");

  let entities = server.clone_entities().unwrap();
  let ship = entities.ships.get("ship1").unwrap();
  assert_eq!(ship.weapons(), custom_armament());
  assert_eq!(
    ship.active_weapons.len(),
    2,
    "active_weapons must be sized to the ship's armament, not the design's four weapons"
  );
  assert_eq!(
    ship.design.weapons.len(),
    4,
    "the design itself must be untouched by a per-ship armament"
  );

  // And it survives serialization out to a client.
  let wire: serde_json::Value = serde_json::from_str(&entities_json(&server)).unwrap();
  assert_eq!(
    wire["ships"][0]["weapons"],
    json!([{"kind":"Beam","mount":{"Turret":3}},{"kind":"Missile","mount":"FixedMount"}])
  );
}

/// Every mount the hardpoint editor can produce must survive the round trip.
/// The editor offers bays and barbettes as well as turrets and fixed mounts, so
/// a client can now send mount shapes no shipped design happens to use.
#[test(tokio::test)]
async fn test_add_ship_accepts_every_mount_shape() {
  let server = setup_test_with_server().await;

  let request = r#"{"name":"ship1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"design":"Buccaneer",
        "weapons":[{"kind":"Particle","mount":"Barbette"},
                   {"kind":"Missile","mount":{"Bay":"Small"}},
                   {"kind":"Beam","mount":{"Bay":"Medium"}},
                   {"kind":"Pulse","mount":{"Bay":"Large"}},
                   {"kind":"Sand","mount":{"Turret":1}}]}"#;
  server.add_ship(serde_json::from_str(request).unwrap()).unwrap();

  let entities = server.clone_entities().unwrap();
  let ship = entities.ships.get("ship1").unwrap();
  assert_eq!(
    ship.weapons(),
    vec![
      Weapon::single(WeaponType::Particle, WeaponMount::Barbette),
      Weapon::single(WeaponType::Missile, WeaponMount::Bay(BaySize::Small)),
      Weapon::single(WeaponType::Beam, WeaponMount::Bay(BaySize::Medium)),
      Weapon::single(WeaponType::Pulse, WeaponMount::Bay(BaySize::Large)),
      Weapon::uniform(WeaponType::Sand, WeaponMount::Turret, 1),
    ]
  );
  assert_eq!(ship.active_weapons.len(), 5);

  // And it comes back out on the wire exactly as sent.
  let wire: serde_json::Value = serde_json::from_str(&entities_json(&server)).unwrap();
  assert_eq!(
    wire["ships"][0]["weapons"],
    json!([{"kind":"Particle","mount":"Barbette"},
           {"kind":"Missile","mount":{"Bay":"Small"}},
           {"kind":"Beam","mount":{"Bay":"Medium"}},
           {"kind":"Pulse","mount":{"Bay":"Large"}},
           {"kind":"Sand","mount":{"Turret":1}}])
  );
}

/// A ship added without a weapon list keeps inheriting its design's weapons,
/// and emits no `weapons` key on the wire.
#[test(tokio::test)]
async fn test_add_ship_without_weapons_inherits_design() {
  let server = setup_test_with_server().await;

  let request = r#"{"name":"ship1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"design":"Buccaneer"}"#;
  server.add_ship(serde_json::from_str(request).unwrap()).unwrap();

  let entities = server.clone_entities().unwrap();
  let ship = entities.ships.get("ship1").unwrap();
  assert_eq!(ship.weapons(), ship.design.weapons.as_slice());
  assert_eq!(ship.active_weapons.len(), 4);

  let wire: serde_json::Value = serde_json::from_str(&entities_json(&server)).unwrap();
  assert!(
    wire["ships"][0].get("weapons").is_none(),
    "a ship with no armament of its own must not emit a weapons key"
  );
}

/// Client-supplied armament is validated: a turret that isn't single, double or
/// triple would panic later in combat resolution when the weapon is named.
#[test(tokio::test)]
async fn test_add_ship_rejects_illegal_armament() {
  let server = setup_test_with_server().await;

  let quad_turret = r#"{"name":"ship1","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"design":"Buccaneer",
        "weapons":[{"kind":"Beam","mount":{"Turret":4}}]}"#;
  let error = server.add_ship(serde_json::from_str(quad_turret).unwrap()).unwrap_err();
  // The message now covers every mount, since a bay or barbette holding more
  // than one gun is equally illegal.
  assert!(error.contains("Illegal mount holding 4 weapons"), "unexpected error: {error}");

  let many = (0..257)
    .map(|_| json!({"kind": "Beam", "mount": {"Turret": 1}}))
    .collect::<Vec<_>>();
  let too_many = json!({"name":"ship2","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],
        "design":"Buccaneer","weapons": many});
  let error = server.add_ship(serde_json::from_value(too_many).unwrap()).unwrap_err();
  assert!(error.contains("more than the limit"), "unexpected error: {error}");

  assert!(
    server.clone_entities().unwrap().ships.is_empty(),
    "a rejected request must not add a ship"
  );
}

/// Queued actions address weapons by index, so re-arming a ship must drop its
/// fire and point-defense orders.  Non-weapon actions are unrelated to the
/// armament and stay queued.
#[test(tokio::test)]
async fn test_rearming_a_ship_clears_its_weapon_actions() {
  use crate::action::ShipAction;
  let server = setup_test_with_server().await;

  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0],"design":"Buccaneer"}"#;
  server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  let target = r#"{"name":"ship2","position":[5000,0,5000],"velocity":[0,0,0],"design":"Gazelle"}"#;
  server.add_ship(serde_json::from_str(target).unwrap()).unwrap();

  let actions = json!([["ship1", [
      {"FireAction": {"weapon_id": 3, "target": "ship2"}},
      {"PointDefenseAction": {"weapon_id": 2}},
      {"SensorLock": {"target": "ship2"}}
  ]]]);
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&actions.to_string()).unwrap())
    .unwrap();

  // Re-arm ship1 down to two weapons: weapon_id 3 and 2 no longer exist.
  let rearmed = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0],"design":"Buccaneer",
        "weapons":[{"kind":"Beam","mount":{"Turret":3}},{"kind":"Missile","mount":"FixedMount"}]}"#;
  server.add_ship(serde_json::from_str(rearmed).unwrap()).unwrap();

  let entities = server.clone_entities().unwrap();
  let (_, remaining) = entities
    .actions
    .iter()
    .find(|(name, _)| name == "ship1")
    .expect("ship1 keeps its non-weapon actions");
  assert_eq!(
    remaining,
    &vec![ShipAction::SensorLock {
      target: "ship2".to_string(),
      operator: 0
    }],
    "only the weapon-bound actions should have been dropped"
  );
}

/// A captain's boosts live under the *captain's* ship, so re-arming a ship has
/// to sweep every action list — not just that ship's own.
#[test(tokio::test)]
async fn test_rearming_a_ship_clears_boosts_aimed_at_its_weapons() {
  use crate::action::{BoostTarget, ShipAction};
  let server = setup_test_with_server().await;

  for name in ["ship1", "ship2"] {
    let ship = format!(r#"{{"name":"{name}","position":[0,0,0],"velocity":[0,0,0],"design":"Buccaneer"}}"#);
    server.add_ship(serde_json::from_str(&ship).unwrap()).unwrap();
  }

  // ship2's captain boosts one of ship1's weapons and one of its own.
  let actions = json!([["ship2", [
      {"LeadershipCheck": {"boosts": [
          {"Fire": {"ship": "ship1", "weapon_id": 3}},
          {"Fire": {"ship": "ship2", "weapon_id": 0}}
      ]}}
  ]]]);
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&actions.to_string()).unwrap())
    .unwrap();

  let rearmed = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0],"design":"Buccaneer",
        "weapons":[{"kind":"Beam","mount":{"Turret":3}}]}"#;
  server.add_ship(serde_json::from_str(rearmed).unwrap()).unwrap();

  let entities = server.clone_entities().unwrap();
  let (_, remaining) = entities
    .actions
    .iter()
    .find(|(name, _)| name == "ship2")
    .expect("ship2 keeps its own boost");
  assert_eq!(
    remaining,
    &vec![ShipAction::LeadershipCheck {
      boosts: vec![BoostTarget::Fire {
        ship: "ship2".to_string(),
        weapon_id: 0
      }]
    }],
    "only the boost pointed at the re-armed ship should have been dropped"
  );
}

/// Re-submitting a ship without changing its armament must not disturb the
/// queue: the "Update" path is used for position edits too.
#[test(tokio::test)]
async fn test_updating_a_ship_without_rearming_keeps_fire_actions() {
  let server = setup_test_with_server().await;

  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0],"design":"Buccaneer"}"#;
  server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  let target = r#"{"name":"ship2","position":[5000,0,5000],"velocity":[0,0,0],"design":"Gazelle"}"#;
  server.add_ship(serde_json::from_str(target).unwrap()).unwrap();

  let actions = json!([["ship1", [{"FireAction": {"weapon_id": 1, "target": "ship2"}}]]]);
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_str(&actions.to_string()).unwrap())
    .unwrap();

  // Same design, no explicit weapons: the armament is unchanged, only position.
  let moved = r#"{"name":"ship1","position":[100,0,0],"velocity":[0,0,0],"design":"Buccaneer"}"#;
  server.add_ship(serde_json::from_str(moved).unwrap()).unwrap();

  let entities = server.clone_entities().unwrap();
  let (_, remaining) = entities
    .actions
    .iter()
    .find(|(name, _)| name == "ship1")
    .expect("ship1 keeps its fire action");
  assert_eq!(remaining.len(), 1, "an unchanged armament must not clear the queue");
}

/// Scenario files round-trip: a ship with its own armament writes a `weapons`
/// array back out, and a ship without one still writes no key at all.
#[test(tokio::test)]
async fn test_scenario_round_trip_with_and_without_weapons() {
  // Seeds the global ship templates so "Buccaneer" resolves on load.
  let _server = setup_test_with_server().await;

  let entities = Entities::load_from_bytes(WEAPONS_SCENARIO.as_bytes(), "weapons_test.json").unwrap();
  {
    let stock = entities.ships.get("Stock").unwrap();
    assert_eq!(stock.weapons(), stock.design.weapons.as_slice());
    assert_eq!(stock.active_weapons.len(), 4);
    let custom = entities.ships.get("Custom").unwrap();
    assert_eq!(custom.weapons(), custom_armament());
    assert_eq!(custom.active_weapons.len(), 2);
  }

  let saved: serde_json::Value = serde_json::from_slice(&entities.to_scenario_file_json().unwrap()).unwrap();
  let ships = saved["ships"].as_array().unwrap();
  let stock = ships.iter().find(|s| s["name"] == "Stock").unwrap();
  let custom = ships.iter().find(|s| s["name"] == "Custom").unwrap();
  assert!(
    stock.get("weapons").is_none(),
    "a stock ship must save without a weapons key so old scenario files are unchanged"
  );
  assert_eq!(
    custom["weapons"],
    json!([{"kind":"Beam","mount":{"Turret":3}},{"kind":"Missile","mount":"FixedMount"}])
  );

  // And what we saved loads back to the same armament.
  let reloaded = Entities::load_from_bytes(saved.to_string().as_bytes(), "weapons_test.json").unwrap();
  assert_eq!(reloaded.ships.get("Custom").unwrap().weapons(), custom_armament());
}

/// `Reset` restores each ship's own armament, not just its design's.
#[test(tokio::test)]
async fn test_reset_preserves_ship_weapons() {
  crate::ship::config_test_ship_templates().await;

  let path = std::env::temp_dir().join("callisto_test_reset_preserves_ship_weapons.json");
  std::fs::write(&path, WEAPONS_SCENARIO).unwrap();
  let server = Server::new("test", path.to_str().unwrap()).await;

  assert_eq!(
    server.clone_entities().unwrap().ships.get("Custom").unwrap().weapons(),
    custom_armament()
  );

  // Re-adding an existing ship without a weapon list drops it back to the design.
  let strip = r#"{"name":"Custom","position":[0.0,0.0,0.0],"velocity":[0.0,0.0,0.0],"design":"Buccaneer"}"#;
  server.add_ship(serde_json::from_str(strip).unwrap()).unwrap();
  {
    let entities = server.clone_entities().unwrap();
    let ship = entities.ships.get("Custom").unwrap();
    assert_eq!(ship.weapons(), ship.design.weapons.as_slice());
    assert_eq!(ship.active_weapons.len(), 4);
  }

  server.reset().unwrap();

  let entities = server.clone_entities().unwrap();
  let ship = entities.ships.get("Custom").unwrap();
  assert_eq!(ship.weapons(), custom_armament());
  assert_eq!(ship.active_weapons.len(), 2);
  assert_eq!(
    entities.ships.get("Stock").unwrap().weapons().len(),
    4,
    "a stock ship still inherits its design after a reset"
  );

  std::fs::remove_file(&path).ok();
}

#[test(tokio::test)]
#[cfg_attr(feature = "ci", ignore = "Not testable in CI environment.")]
async fn test_list_gcs_dir() {
  // This test requires actual GCS credentials
  // Skip in CI environments

  // Create a test bucket name and directory
  let test_bucket = "callisto-scenarios";
  let test_dir = format!("gs://{test_bucket}");

  // Call the function
  let result = list_local_or_cloud_dir(&test_dir).await;

  // Just verify that the function runs without error
  // We can't predict the actual contents
  assert!(result.is_ok(), "Failed to list GCS directory: {:?}", result.unwrap_err());
  assert!(result.unwrap().len() > 2, "Expected at least 3 files in the GCS directory");
}

const AI_SCENARIO: &str = r#"{
  "metadata": {"name": "Ambush", "description": "", "owner": "test@test.com"},
  "ships": [
    {"name":"Crewed","position":[0,0,0],"velocity":[0,0,0],"plan":[[[0,0,0],50000]],"design":"Buccaneer"},
    {"name":"Pirate","position":[0,0,0],"velocity":[0,0,0],"plan":[[[0,0,0],50000]],"design":"Buccaneer",
     "controller":"AI","orders":"Stay dark until the yacht passes the moon, then close."}
  ]
}"#;

/// A scenario can hand a ship to the AI and give it doctrine, and both survive
/// a save. A ship crewed by people saves with neither key, so every scenario
/// written before AI control existed is unchanged.
#[test(tokio::test)]
async fn test_scenario_round_trip_with_controller_and_orders() {
  use crate::ship::Controller;
  let _server = setup_test_with_server().await;

  let entities = Entities::load_from_bytes(AI_SCENARIO.as_bytes(), "ai_test.json").unwrap();
  {
    let pirate = entities.ships.get("Pirate").unwrap();
    assert_eq!(pirate.controller, Controller::Ai);
    assert_eq!(
      pirate.orders.as_deref(),
      Some("Stay dark until the yacht passes the moon, then close.")
    );
    let crewed = entities.ships.get("Crewed").unwrap();
    assert_eq!(crewed.controller, Controller::Human);
    assert!(crewed.orders.is_none());
  }

  let saved: serde_json::Value = serde_json::from_slice(&entities.to_scenario_file_json().unwrap()).unwrap();
  let ships = saved["ships"].as_array().unwrap();
  let crewed = ships.iter().find(|s| s["name"] == "Crewed").unwrap();
  let pirate = ships.iter().find(|s| s["name"] == "Pirate").unwrap();
  assert!(crewed.get("controller").is_none() && crewed.get("orders").is_none());
  assert_eq!(pirate["controller"], json!("AI"));
  assert_eq!(
    pirate["orders"],
    json!("Stay dark until the yacht passes the moon, then close.")
  );
}

/// Switching a ship to AI and back, and giving it orders, from a console.
/// Blank orders clear them.
#[test(tokio::test)]
async fn test_set_controller_and_orders() {
  use crate::payloads::SetShipController;
  use crate::ship::Controller;
  let server = setup_test_with_server().await;
  server
    .add_ship(AddShipMsg {
      name: "Pirate".to_string(),
      position: Vec3::zero(),
      velocity: Vec3::zero(),
      design: ShipDesignTemplate::default().name.clone(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: Some(Controller::Ai),
      orders: Some("Close and board.".to_string()),
      software: None,
      aboard: None,
      reserve: None,
    })
    .unwrap();
  let read = |server: &Server| {
    let entities = server.clone_entities().unwrap();
    let ship = entities.ships.get("Pirate").unwrap();
    (ship.controller, ship.orders.clone())
  };
  assert_eq!(read(&server), (Controller::Ai, Some("Close and board.".to_string())));

  server
    .world()
    .unwrap()
    .set_ship_controller(&SetShipController {
      ship_name: "Pirate".to_string(),
      controller: Controller::Human,
    })
    .unwrap();
  server
    .world()
    .unwrap()
    .set_orders("Pirate", crate::payloads::OrdersScope::Ship, Some("  Hold here.  "))
    .unwrap();
  assert_eq!(read(&server), (Controller::Human, Some("Hold here.".to_string())));

  server
    .world()
    .unwrap()
    .set_orders("Pirate", crate::payloads::OrdersScope::Ship, Some("   "))
    .unwrap();
  assert_eq!(read(&server).1, None);

  assert!(server
    .world()
    .unwrap()
    .set_ship_controller(&SetShipController {
      ship_name: "Nobody".to_string(),
      controller: Controller::Ai,
    })
    .is_err());
}

/// The AI's report on a ship: only an AI-crewed ship takes one, and handing
/// the ship back to its crew clears it.
#[test(tokio::test)]
async fn test_ai_report_follows_the_controller() {
  use crate::payloads::{SetAiReport, SetShipController};
  use crate::ship::{AiReport, AiStatus, Controller};
  let server = setup_test_with_server().await;
  server
    .add_ship(AddShipMsg {
      name: "Pirate".to_string(),
      position: Vec3::zero(),
      velocity: Vec3::zero(),
      design: ShipDesignTemplate::default().name.clone(),
      crew: None,
      weapons: None,
      magazine: None,
      active_sensors: None,
      transmitting: None,
      team: None,
      contacts: None,
      features_on: None,
      controller: Some(Controller::Ai),
      orders: None,
      software: None,
      aboard: None,
      reserve: None,
    })
    .unwrap();
  let report = AiReport {
    round: 1,
    status: AiStatus::Ready,
    plan: Some("Close and board.".to_string()),
    rationale: Some("She cannot outrun us.".to_string()),
  };
  server
    .world()
    .unwrap()
    .set_ai_report(&SetAiReport {
      ship_name: "Pirate".to_string(),
      report: Some(report.clone()),
    })
    .unwrap();
  let read = |server: &Server| {
    let entities = server.clone_entities().unwrap();
    let ship = entities.ships.get("Pirate").unwrap();
    ship.ai_report.clone()
  };
  assert_eq!(read(&server), Some(report.clone()));

  server
    .world()
    .unwrap()
    .set_ship_controller(&SetShipController {
      ship_name: "Pirate".to_string(),
      controller: Controller::Human,
    })
    .unwrap();
  assert_eq!(read(&server), None, "taking the ship back clears the AI's report");
  assert!(
    server
      .world()
      .unwrap()
      .set_ai_report(&SetAiReport {
        ship_name: "Pirate".to_string(),
        report: Some(report),
      })
      .is_err(),
    "a human-crewed ship takes no AI report"
  );
}

/// Rounds count from 1 and go up by one each update. The count goes over the
/// wire but never into a saved scenario, which always opens at the start.
#[test(tokio::test)]
async fn test_rounds_count_up_and_stay_out_of_scenario_files() {
  let server = setup_test_with_server().await;
  assert_eq!(server.clone_entities().unwrap().round, 1);
  server.update().unwrap();
  server.update().unwrap();
  let entities = server.clone_entities().unwrap();
  assert_eq!(entities.round, 3);

  let wire: serde_json::Value = serde_json::to_value(&entities).unwrap();
  assert_eq!(wire["round"], json!(3));
  let saved: serde_json::Value = serde_json::from_slice(&entities.to_scenario_file_json().unwrap()).unwrap();
  assert!(saved.get("round").is_none(), "a saved scenario must open at round 1");
}

/// A scenario the builder has open is not crewed by AI: its sessions are
/// recognised by the builder's prefix.
#[test]
fn builder_sessions_are_not_games() {
  use crate::processor::is_scenario_builder;
  assert!(is_scenario_builder("SCENARIO-Thebus-4821"));
  assert!(!is_scenario_builder("Thebus"));
  assert!(!is_scenario_builder("TUTORIAL-1234"));
}

/// The tutorial's builder sessions are builder sessions, and are told apart
/// so their saves are not written.
#[test]
fn tutorial_builder_sessions_are_builder_sessions() {
  use crate::processor::{is_scenario_builder, is_tutorial_builder};
  assert!(is_tutorial_builder("SCENARIO-$TUTORIAL-amber-river-lamp"));
  assert!(is_scenario_builder("SCENARIO-$TUTORIAL-amber-river-lamp"));
  assert!(!is_tutorial_builder("SCENARIO-amber-river-lamp"));
  assert!(!is_tutorial_builder("$TUTORIAL-amber-river-lamp"));
}

/// The two ways a mount is reloaded, through a whole round. A Patrol Corvette
/// has two triple-rack turrets (mounts 3 and 4) holding twelve each, with 48
/// in stores, and one gunner more than mounts.
///
/// The first Reload chosen takes the spare gunner, so that mount fires and is
/// refilled in the same round. The second finds none left: its own gunner
/// reloads, and it makes no attack. Neither Reload is kept for the next round,
/// though the Fire orders are.
#[test(tokio::test)]
async fn test_spare_and_own_gunner_reloads() {
  let server = setup_test_with_server().await;
  let ship = r#"{"name":"ship1","position":[0,0,0],"velocity":[0,0,0], "design":"Patrol Corvette - Type T","software":[],
        "crew":{"pilot":0,"sensors":[],"engineers":[],"gunnery":[0, 0, 0, 0, 0]}}"#;
  server.add_ship(serde_json::from_str(ship).unwrap()).unwrap();
  // Long range: the salvoes are still flying when the test ends.
  let ship2 = r#"{"name":"ship2","position":[3000000,0,0],"velocity":[0,0,0], "design":"Patrol Corvette - Type T","software":[]}"#;
  server.add_ship(serde_json::from_str(ship2).unwrap()).unwrap();
  server.world().unwrap().establish_initial_contacts();

  let racks = |server: &Server| {
    let entities = server.clone_entities().unwrap();
    let ship = entities.ships.get("ship1").unwrap();
    (ship.loaded(2).missiles, ship.loaded(3).missiles, ship.magazine.missiles)
  };
  assert_eq!(racks(&server), (12, 12, 48));

  let fire = json!([["ship1", [
      {"FireAction": {"weapon_id": 2, "target": "ship2"}},
      {"FireAction": {"weapon_id": 3, "target": "ship2"}},
  ]]]);
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_value(fire).unwrap())
    .unwrap();
  let first: Vec<String> = server.update().unwrap().iter().map(EffectMsg::rendered).collect();
  assert_eq!(
    racks(&server),
    (9, 9, 48),
    "three away from each rack, nothing reloads by itself: {first:#?}"
  );

  // Mount 4's Reload is chosen first, so it takes the spare.
  let reload = json!([["ship1", [
      {"ReloadAction": {"weapon_id": 3}},
      {"ReloadAction": {"weapon_id": 2}},
  ]]]);
  server
    .world()
    .unwrap()
    .merge_actions(serde_json::from_value(reload).unwrap())
    .unwrap();
  let effects = server.update().unwrap();
  let lines: Vec<String> = effects.iter().map(EffectMsg::rendered).collect();
  let launches = lines.iter().filter(|line| line.contains("launches")).count();
  assert_eq!(launches, 1, "only the spare-crewed mount fires: {lines:#?}");
  assert_eq!(
    racks(&server),
    (12, 12, 48 - 6 - 3),
    "mount 4 fired three and was refilled; mount 3 was refilled instead of firing"
  );
  let spare = lines
    .iter()
    .find(|line| line.contains("reloads mount 4"))
    .expect("a line for mount 4");
  assert!(spare.contains("spare gunner") && spare.contains("12 of 12 missiles"), "{spare}");
  let own = lines
    .iter()
    .find(|line| line.contains("reloads mount 3"))
    .expect("a line for mount 3");
  assert!(own.contains("made no attack"), "{own}");

  let entities = server.clone_entities().unwrap();
  let (_, queued) = entities.actions.iter().find(|(ship, _)| ship == "ship1").unwrap();
  assert_eq!(queued.len(), 2, "the Fire orders stand, the Reloads are spent: {queued:?}");
}

/// A round is played even when a queued order names a weapon its ship
/// doesn't have.
#[test(tokio::test)]
async fn a_round_ignores_orders_for_missing_weapons() {
  crate::ship::config_test_ship_templates().await;
  let mut entities = Entities::new();
  let design = Arc::new(crate::ship::ShipDesignTemplate::default());
  let at = crate::entity::Vec3::new(0.0, 0.0, 0.0);
  for name in ["Shooter", "Target"] {
    entities.add_ship(name.to_string(), at, at, &design, None, None);
  }
  entities.actions = vec![(
    "Shooter".to_string(),
    vec![
      ShipAction::FireAction {
        weapon_id: design.weapons.len(),
        target: "Target".to_string(),
        called_shot_system: None,
        firing_kind: None,
        salvo_size: None,
        warhead: None,
        fire_control_dm: 0,
        computer_fired: false,
      },
      ShipAction::PointDefenseAction {
        weapon_id: design.weapons.len(),
        protecting: None,
      },
    ],
  )];
  let round = entities.round;
  let server = Server::from_scenario("game", &entities);
  server.update().unwrap();
  assert_eq!(server.clone_entities().unwrap().round, round + 1);
}

/// A game with nothing in it yet.
async fn an_empty_game() -> Server {
  crate::ship::config_test_ship_templates().await;
  Server::from_scenario("game", &Entities::new())
}

fn ship_with(field: &str, value: serde_json::Value) -> AddShipMsg {
  let mut ship = serde_json::json!({
    "name": "Ship", "position": [0, 0, 0], "velocity": [0, 0, 0], "design": "Buccaneer"
  });
  ship[field] = value;
  serde_json::from_value(ship).unwrap()
}

fn planet_with(field: &str, value: serde_json::Value) -> AddPlanetMsg {
  let mut planet = serde_json::json!({
    "name": "World", "position": [0, 0, 0], "color": "blue", "primary": null, "radius": 6.4e6, "mass": 6e24
  });
  planet[field] = value;
  serde_json::from_value(planet).unwrap()
}

#[test(tokio::test)]
async fn a_ship_past_the_limits_is_refused_and_not_added() {
  let server = an_empty_game().await;
  let battery = |count: u32| json!([{"kind": "Beam", "mount": {"Turret": 1}, "count": count}]);
  for (field, value) in [
    ("position", json!([0, 1.1e13, 0])),
    ("velocity", json!([1.1e7, 0, 0])),
    ("weapons", battery(5_001)),
  ] {
    let refused = server.add_ship(ship_with(field, value)).unwrap_err();
    assert!(refused.contains("limit"), "{field}: {refused}");
    assert!(server.clone_entities().unwrap().ships.is_empty(), "{field}");
  }
  for (field, value) in [
    ("position", json!([0, 1e13, 0])),
    ("velocity", json!([1e7, 0, 0])),
    ("weapons", battery(5_000)),
  ] {
    assert!(server.add_ship(ship_with(field, value)).is_ok(), "{field}");
  }
}

#[test(tokio::test)]
async fn a_planet_past_the_limits_is_refused_and_not_added() {
  let server = an_empty_game().await;
  for (field, value) in [
    ("position", json!([0, 1.1e13, 0])),
    ("radius", json!(2.1e12)),
    ("radius", json!(0)),
    ("radius", json!("NaN")),
    ("mass", json!(1.1e33)),
    ("mass", json!(-1)),
  ] {
    let name = format!("{field} {value}");
    assert!(
      server.world().unwrap().place_planet(planet_with(field, value)).is_err(),
      "{name}"
    );
    assert!(server.clone_entities().unwrap().planets.is_empty(), "{name}");
  }
}

#[test(tokio::test)]
async fn a_full_game_takes_no_more_planets_but_lets_them_be_changed() {
  let server = an_empty_game().await;
  for number in 0..MAX_PLANETS {
    let planet = planet_with("name", json!(format!("World {number}")));
    assert!(server.world().unwrap().place_planet(planet).is_ok(), "{number}");
  }
  assert!(server
    .world()
    .unwrap()
    .place_planet(planet_with("name", json!("One more")))
    .is_err());
  assert!(server
    .world()
    .unwrap()
    .place_planet(planet_with("name", json!("World 0")))
    .is_ok());
  assert_eq!(server.clone_entities().unwrap().planets.len(), MAX_PLANETS);
}

#[test(tokio::test)]
async fn a_flight_plan_can_have_only_so_many_operations() {
  let server = an_empty_game().await;
  server.add_ship(ship_with("name", json!("Ship"))).unwrap();
  let plan = |count: usize| {
    serde_json::from_value(json!({"name": "Ship", "plan": vec![json!([[1.0, 0.0, 0.0], 1]); count]})).unwrap()
  };
  assert!(server.world().unwrap().set_plan(&plan(MAX_PLAN_OPERATIONS + 1)).is_err());
  assert!(server.world().unwrap().set_plan(&plan(MAX_PLAN_OPERATIONS)).is_ok());
}

#[test(tokio::test)]
async fn too_many_orders_are_refused_and_none_added() {
  let server = an_empty_game().await;
  let orders = |count| vec![("Ship".to_string(), vec![ShipAction::JamMissiles { operator: 0 }; count])];
  let limit = MAX_SHIP_ACTIONS;
  assert!(server.world().unwrap().merge_actions(orders(limit + 1)).is_err());
  assert_eq!(server.clone_entities().unwrap().actions, vec![]);
  assert!(server.world().unwrap().merge_actions(orders(limit)).is_ok());
  assert_ne!(server.clone_entities().unwrap().actions, vec![]);
}
