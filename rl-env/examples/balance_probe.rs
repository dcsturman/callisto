//! What decides a generated fight: plays each fight a fixed number of games,
//! network against itself, and writes one JSON line per fight with the
//! result and what each side was drawn (spend, size, crew skill, fittings).
//!
//! ```text
//! cargo run --release --example balance_probe -- skirmish,strike 150 8 10 > probe.jsonl
//! ```
//!
//! A fifth argument, `cross`, pits each fight's blue against the red of
//! another seed's fight of the same kind: sides bought to unrelated budgets,
//! for data with a wide spread of mismatches.

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used, clippy::string_slice)]

use std::sync::{Arc, Mutex};

use ai_ships::harness::play;
use callisto::entity::Entities;
use callisto::ship::Team;
use callisto::software::SoftwareKind;
use callisto_rl::generate::{generate, Kind};
use serde_json::json;

fn side(world: &Entities, team: Team) -> serde_json::Value {
  let ships: Vec<_> = world
    .ships
    .values()
    .map(|ship| ship.read().unwrap())
    .filter(|ship| ship.team == Some(team))
    .collect();
  let n = ships.len().max(1) as f64;
  let price: f64 = ships
    .iter()
    .map(|s| s.design.cost_mcr.unwrap_or(f64::from(s.design.displacement) * 0.25))
    .sum();
  let tons: f64 = ships.iter().map(|s| f64::from(s.design.displacement)).sum();
  let skill: f64 = ships
    .iter()
    .map(|s| {
      let craft = s.design.displacement <= 100;
      f64::from(s.get_crew().get_pilot()) - if craft { 1.0 } else { 0.0 }
    })
    .sum::<f64>()
    / n;
  let armor: f64 = ships.iter().map(|s| f64::from(s.design.armor)).sum::<f64>() / n;
  let thrust: f64 = ships.iter().map(|s| f64::from(s.design.maneuver)).sum::<f64>() / n;
  let tl: f64 = ships.iter().map(|s| f64::from(s.design.tl)).sum::<f64>() / n;
  let evade: f64 = ships
    .iter()
    .map(|s| {
      s.design
        .software
        .iter()
        .filter(|sw| sw.kind == SoftwareKind::Evade)
        .map(|sw| f64::from(sw.level))
        .fold(0.0, f64::max)
    })
    .sum::<f64>()
    / n;
  let cm: f64 = ships.iter().filter(|s| s.design.countermeasures.is_some()).count() as f64 / n;
  let craft = ships.iter().filter(|s| s.design.displacement <= 100).count();
  let hold = ships.iter().any(|s| matches!(s.goal, Some(callisto::ship::Goal::Hold)));
  let designs: Vec<(&str, f64, Option<&str>)> = ships
    .iter()
    .map(|s| {
      (
        s.design.name.as_str(),
        s.design.cost_mcr.unwrap_or(f64::from(s.design.displacement) * 0.25),
        s.design.role.as_deref(),
      )
    })
    .collect();
  json!({"designs": designs, "ships": ships.len(), "craft": craft, "price": price, "tons": tons, "skill": skill,
         "armor": armor, "thrust": thrust, "tl": tl, "evade": evade, "cm": cm, "hold": hold})
}

fn main() {
  let given: Vec<String> = std::env::args().skip(1).collect();
  let kinds: Vec<Kind> = given[0].split(',').map(|k| Kind::parse(&format!("gen:{k}")).unwrap()).collect();
  let fights: u64 = given[1].parse().unwrap();
  let games: u32 = given[2].parse().unwrap();
  let threads: usize = given[3].parse().unwrap();
  let cross = given.get(4).is_some_and(|mode| mode == "cross");
  let network = "../ai-ships/networks/side.cside";
  tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .unwrap()
    .block_on(async {
      callisto::ship::replace_ship_templates(
        callisto::ship::load_ship_templates_from_dir("../callisto/ship_templates")
          .await
          .unwrap(),
      );
    });
  // Seeds well clear of the calibration's 0..600.
  let queue: Vec<(Kind, u64)> = (10_000..10_000 + fights)
    .flat_map(|seed| kinds.iter().map(move |k| (*k, seed)))
    .collect();
  let queue = Arc::new(Mutex::new(queue));
  let workers: Vec<_> = (0..threads)
    .map(|_| {
      let queue = Arc::clone(&queue);
      std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        loop {
          // Its own statement, so the lock is let go before the games.
          let next = queue.lock().unwrap().pop();
          let Some((kind, seed)) = next else { break };
          let designs = callisto::ship::get_ship_templates_snapshot();
          let mut world = generate(kind, seed, &designs);
          if cross {
            let other = generate(kind, seed + 1_000_000, &designs);
            let red = |ship: &std::sync::Arc<std::sync::RwLock<callisto::ship::Ship>>| {
              ship.read().unwrap().team == Some(Team::Red)
            };
            world.ships.retain(|_, ship| !red(ship));
            world.ships.extend(other.ships.into_iter().filter(|(_, ship)| red(ship)));
          }
          let path =
            std::env::temp_dir().join(format!("probe-{}-{}-{seed}.json", std::process::id(), &kind.name()[4..]));
          std::fs::write(&path, world.to_scenario_file_json().unwrap()).unwrap();
          let scenario = path.to_string_lossy().into_owned();
          let name = format!("side~:{network}");
          let commanders =
            |_side: &str, seed: u64| callisto_rl::commander::named(&name, seed).map(|c| (name.clone(), c));
          let (mut blue, mut red, mut drawn) = (0, 0, 0);
          for game in 1..=games {
            let outcome = runtime
              .block_on(play(&scenario, &commanders, 60, u64::from(game), None))
              .unwrap();
            match outcome.winner.as_deref() {
              Some(w) if w.to_lowercase().contains("blue") => blue += 1,
              Some(_) => red += 1,
              None => drawn += 1,
            }
          }
          let _ = std::fs::remove_file(&path);
          println!(
            "{}",
            json!({"kind": &kind.name()[4..], "seed": seed, "blue": blue, "red": red, "drawn": drawn,
                   "b": side(&world, Team::Blue), "r": side(&world, Team::Red)})
          );
        }
      })
    })
    .collect();
  for w in workers {
    w.join().unwrap();
  }
}
