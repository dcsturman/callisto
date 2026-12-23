//! How much the worlds in generated fights matter:
//! `cargo run --release --example world_stats -- [games a kind]`
//!
//! Plays that many games (20 unless told) of each kind of fight beside a
//! world, Close against Kiter, and prints how often a ship was in a world's
//! pull, how often a world hid one ship from an enemy, and how many ships
//! flew into the ground.

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use callisto::cover::blocking;
use callisto::entity::{Entity, G};
use callisto::gravity::{field, FIELD_FLOOR};
use callisto_rl::game::{Control, Game, Scenario};
use cgmath::InnerSpace;

fn share(count: u64, of: u64) -> f64 {
  #[allow(clippy::cast_precision_loss)]
  let share = 100.0 * count as f64 / of.max(1) as f64;
  share
}

fn main() {
  let games: u64 = std::env::args().nth(1).map_or(20, |n| n.parse().expect("a number of games"));
  let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  let controls = [
    Control::Baseline("close".to_string()),
    Control::Baseline("kiter".to_string()),
  ];
  println!("kind               games  in pull  over 0.1 G  hidden pairs  crashes  rounds");
  for kind in [
    "skirmish", "battle", "dogfight", "escort", "strike", "capital", "carrier", "fleet",
  ] {
    let entry = format!("gen:{kind}+world:1");
    let scenario = runtime.block_on(async {
      callisto::ship::replace_ship_templates(
        callisto::ship::load_ship_templates_from_dir("../callisto/ship_templates")
          .await
          .unwrap(),
      );
      Arc::new(Scenario::load(&entry).await.unwrap())
    });
    let mut game = Game::varied(Arc::clone(&scenario), &controls, 1, 40, 0.3);
    let (mut ship_rounds, mut pulled, mut hard, mut pairs, mut hidden, mut crashes, mut rounds) =
      (0u64, 0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    for seed in 0..games {
      game.reset(seed);
      loop {
        let world = game.world();
        let bodies = world.bodies_now();
        let ships: Vec<_> = world.ships.values().map(|ship| ship.read().unwrap().clone()).collect();
        for ship in &ships {
          let pull = field(&bodies, ship.get_position(), 0.0).magnitude();
          ship_rounds += 1;
          pulled += u64::from(pull >= FIELD_FLOOR);
          hard += u64::from(pull >= 0.1 * G);
          for other in ships.iter().filter(|other| other.team != ship.team) {
            pairs += 1;
            hidden += u64::from(blocking(&bodies, ship.get_position(), other.get_position()).is_some());
          }
        }
        rounds += 1;
        if game.step_sides([None, None]).end.is_some() {
          break;
        }
      }
      crashes += u64::from(game.crashes);
    }
    println!(
      "{kind:<18} {games:>5}  {:>6.1}%  {:>9.1}%  {:>11.1}%  {crashes:>7}  {:>6.1}",
      share(pulled, ship_rounds),
      share(hard, ship_rounds),
      share(hidden, pairs),
      share(rounds, games) / 100.0,
    );
  }
}
