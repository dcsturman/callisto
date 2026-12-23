//! Fights beside a world: the generator puts one in, and the scripted
//! commanders fight round it without flying into it.

// Tests are exempt from these rules: see docs/code_review_guide.md.
#![allow(
  clippy::unwrap_used,
  clippy::expect_used,
  clippy::wildcard_enum_match_arm,
  clippy::iter_over_hash_type,
  clippy::clone_on_ref_ptr,
  clippy::redundant_clone,
  clippy::panic,
  clippy::unreachable,
  clippy::string_slice
)]

use std::sync::Arc;

use callisto::entity::Entity;
use callisto_rl::game::{Control, Game, Scenario};
use callisto_rl::generate::{beside_a_world, Kind, WORLD_CLEARANCE};
use cgmath::InnerSpace;

const DESIGNS: &str = "../callisto/ship_templates";

fn load(entry: &str) -> Arc<Scenario> {
  let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  runtime.block_on(async {
    callisto::ship::replace_ship_templates(callisto::ship::load_ship_templates_from_dir(DESIGNS).await.unwrap());
    Arc::new(Scenario::load(entry).await.unwrap())
  })
}

#[test]
fn a_pool_entry_marked_for_a_world_is_the_same_kind_of_fight() {
  assert_eq!(Kind::parse_entry("gen:skirmish+world:3"), Some((Kind::Skirmish, 3)));
  assert_eq!(Kind::parse_entry("gen:battle+world"), Some((Kind::Battle, 0)));
  assert!(beside_a_world("gen:skirmish+world:3") && beside_a_world("gen:strike+world"));
  assert!(!beside_a_world("gen:skirmish:3") && !beside_a_world("Tessaly Crossing.json"));
}

/// Nearly every game of a marked entry opens with a world, a new one each
/// game, and no ship starts close to it. A plain entry never has one.
#[test]
fn a_fight_beside_a_world_opens_with_one_and_every_ship_clear_of_it() {
  let close = Control::Baseline("close".to_string());
  let plain = load("gen:skirmish:1");
  let mut game = Game::new(Arc::clone(&plain), &[close.clone(), close.clone()], 1, 40);
  for seed in 0..10 {
    game.reset(seed);
    assert!(game.world().planets.is_empty());
  }

  let mut with = 0;
  let mut moons = 0;
  let mut places = Vec::new();
  for entry in [
    "gen:skirmish+world:1",
    "gen:battle+world:1",
    "gen:strike+world:1",
    "gen:capital+world:1",
  ] {
    let scenario = load(entry);
    let mut game = Game::varied(Arc::clone(&scenario), &[close.clone(), close.clone()], 1, 40, 0.3);
    for seed in 0..25 {
      game.reset(seed);
      let world = game.world();
      with += u32::from(world.planets.contains_key("World"));
      moons += u32::from(world.planets.contains_key("Moon"));
      for planet in world.planets.values() {
        let planet = planet.read().unwrap();
        places.push(planet.get_position());
        for ship in world.ships.values() {
          let out = (ship.read().unwrap().get_position() - planet.get_position()).magnitude();
          assert!(
            out >= planet.radius * WORLD_CLEARANCE * 0.999,
            "{entry} #{seed}: a ship opens {:.1} radii from {}",
            out / planet.radius,
            planet.get_name()
          );
        }
      }
    }
  }
  assert!(with >= 95, "{with} of 100 games had a world");
  assert!(moons > 0, "some worlds have a moon");
  places.dedup();
  assert!(places.len() > 90, "the worlds are drawn afresh: {} places", places.len());
}

/// Scripted commanders closing on each other beside a world lose no ship to
/// the ground, whichever way the fight takes them.
#[test]
fn scripted_sides_fight_beside_a_world_without_flying_into_it() {
  let close = Control::Baseline("close".to_string());
  let kiter = Control::Baseline("kiter".to_string());
  let mut games = 0;
  let mut crashes = 0;
  for entry in ["gen:skirmish+world:2", "gen:battle+world:2", "gen:dogfight+world:2"] {
    let scenario = load(entry);
    let mut game = Game::varied(Arc::clone(&scenario), &[close.clone(), kiter.clone()], 1, 40, 0.3);
    for seed in 0..12 {
      game.reset(seed);
      if game.world().planets.is_empty() {
        continue;
      }
      games += 1;
      while game.step_sides([None, None]).end.is_none() {}
      crashes += game.crashes;
      if game.crashes > 0 {
        println!("{entry} #{seed}: {} crashed", game.crashes);
      }
    }
  }
  assert!(games >= 30, "{games} games beside a world");
  assert_eq!(crashes, 0, "ships lost to the ground in {games} games");
}
