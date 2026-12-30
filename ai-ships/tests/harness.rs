//! The harness plays real scenarios, reproducibly.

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

use ai_ships::commander::{named, Commander};
use ai_ships::harness::{play, Outcome};
use callisto::ship::{load_ship_templates_from_dir, replace_ship_templates};

const THEBUS: &str = "../callisto/tests/scenarios/thebus.json";

async fn thebus(pirates: &str, executor: &str, seed: u64) -> Outcome {
  replace_ship_templates(load_ship_templates_from_dir("../callisto/ship_templates").await.unwrap());
  let commanders = |side: &str, seed: u64| -> Option<(String, Box<dyn Commander>)> {
    let name = match side {
      "Blue" => pirates,
      "Red" => executor,
      _ => "idle",
    };
    named(name, seed).map(|commander| (name.to_string(), commander))
  };
  play(THEBUS, &commanders, 40, seed, None).await.unwrap()
}

#[tokio::test]
async fn a_seed_replays_the_same_game_and_another_does_not() {
  let first = thebus("close", "close", 7).await;
  assert_eq!(first, thebus("close", "close", 7).await);
  let others: Vec<Outcome> = futures_util::future::join_all((1..=4).map(|seed| thebus("close", "close", seed))).await;
  assert!(
    others
      .iter()
      .any(|other| other.sides != first.sides || other.rounds != first.rounds),
    "different seeds should not all roll the same fight"
  );
}

#[tokio::test]
async fn a_side_that_gives_no_orders_loses() {
  let outcome = thebus("idle", "close", 3).await;
  assert_eq!(outcome.winner.as_deref(), Some("Red"), "{outcome:?}");
  assert_eq!(outcome.sides["Blue"].ships_at_end, 0);
  assert_eq!(outcome.sides["Red"].commander, "close");
}

#[tokio::test]
async fn a_side_with_no_commander_is_an_error() {
  replace_ship_templates(load_ship_templates_from_dir("../callisto/ship_templates").await.unwrap());
  let nobody = |_: &str, _: u64| -> Option<(String, Box<dyn Commander>)> { None };
  assert!(play(THEBUS, &nobody, 5, 1, None).await.is_err());
}

#[tokio::test]
async fn the_built_in_network_plays_and_beats_a_side_that_sits_still() {
  replace_ship_templates(load_ship_templates_from_dir("../callisto/ship_templates").await.unwrap());
  let commanders = |side: &str, seed: u64| -> Option<(String, Box<dyn Commander>)> {
    let name = if side == "Blue" { "network" } else { "idle" };
    ai_ships::network::commander::named(name, seed).map(|commander| (name.to_string(), commander))
  };
  let outcome = play("../callisto/scenarios/Tessaly Crossing.json", &commanders, 40, 5, None)
    .await
    .unwrap();
  assert_eq!(outcome.winner.as_deref(), Some("Blue"), "{outcome:?}");
}

#[test]
fn a_side_with_a_post_holds_it_rather_than_its_course() {
  use ai_ships::network::side::hold_at_post;
  use callisto::entity::Vec3;
  use callisto::tactics::{Helm, Intent};
  let post = Vec3::new(0.0, 0.0, 6.71e8);
  let holding = |helm: Helm| {
    (
      "ship".to_string(),
      Intent {
        helm,
        ..Intent::default()
      },
    )
  };
  let mut intents = vec![
    holding(Helm::Hold),
    holding(Helm::Follow {
      guide: "lead".to_string(),
      guide_helm: Box::new(Helm::Hold),
      guide_cap: None,
    }),
    holding(Helm::OpenRange {
      target: "raider".to_string(),
    }),
  ];
  hold_at_post(&mut intents, Some((post, 25_000_000.0)));
  let at = [0.0, 0.0, 6.71e8];
  assert_eq!(intents[0].1.helm, Helm::Station { position: at });
  assert!(
    matches!(&intents[1].1.helm, Helm::Follow { guide_helm, .. } if **guide_helm == Helm::Station { position: at })
  );
  assert_eq!(
    intents[2].1.helm,
    Helm::OpenRange {
      target: "raider".to_string()
    },
    "other orders stand"
  );

  // A side with no post keeps its course when it holds.
  let mut free = vec![holding(Helm::Hold)];
  hold_at_post(&mut free, None);
  assert_eq!(free[0].1.helm, Helm::Hold);
}

/// The built-in network's crew of an escaping ship that starts clear of every
/// jump limit takes her out, though the network itself would stay and fight.
#[tokio::test]
async fn an_escaping_ship_clear_of_the_jump_limit_leaves() {
  use ai_ships::observation::observe;
  use callisto::server::Server;
  use callisto::ship::Goal;
  use callisto::tactics::EngineerVerb;
  replace_ship_templates(load_ship_templates_from_dir("../callisto/ship_templates").await.unwrap());
  let server = Server::new("escape", "../callisto/scenarios/salif-limit.json").await;
  let mut world = server.clone_entities().unwrap();
  let name = "HMS Executor".to_string();
  world.planets.clear();
  for (goal, leaves) in [(Goal::Escape, true), (Goal::Destroy, false)] {
    world.ships.get_mut(&name).unwrap().goal = Some(goal);
    let mut crew = ai_ships::network::commander::named("network", 1).unwrap();
    let intents = crew.decide(&observe(&world, std::slice::from_ref(&name))).await;
    let going = intents[0]
      .1
      .engineering
      .iter()
      .any(|verb| matches!(verb, EngineerVerb::Jump | EngineerVerb::Power { online: false, .. }));
    let software = intents[0]
      .1
      .software
      .iter()
      .any(|order| order.running && order.program == callisto::software::SoftwareKind::JumpControl);
    assert_eq!(going || software, leaves, "{goal:?}: {:?}", intents[0].1);
  }
}

/// What the jump rule makes of plain orders to launch and to fire everything,
/// for each ship of `world`: her orders by name.
fn ruled(
  world: &callisto::entity::Entities, ordered: Option<callisto::ship::Goal>,
) -> std::collections::BTreeMap<String, callisto::tactics::Intent> {
  use callisto::tactics::{Engage, Flight, Intent};
  let names: Vec<String> = world.ships.keys().cloned().collect();
  let mut intents: Vec<(String, Intent)> = names
    .iter()
    .map(|name| {
      let intent = Intent {
        flight: Some(Flight::Launch {
          craft: vec![],
          count: None,
        }),
        fire: vec![Engage {
          target: "raider".to_string(),
          ..Engage::default()
        }],
        ..Intent::default()
      };
      (name.clone(), intent)
    })
    .collect();
  let view = ai_ships::observation::observe(world, &names);
  ai_ships::network::orders::jump_when_clear(&mut intents, ordered, &view);
  intents.into_iter().collect()
}

#[tokio::test]
async fn only_ships_that_mean_to_escape_and_can_jump_are_sent_off() {
  use callisto::entity::{Entities, Vec3};
  use callisto::ship::{get_ship_templates_snapshot, Goal, PowerSystem};
  replace_ship_templates(load_ship_templates_from_dir("../callisto/ship_templates").await.unwrap());
  let designs = get_ship_templates_snapshot();
  let at_rest = Vec3::new(0.0, 0.0, 0.0);
  let mut crew = callisto::crew::Crew::new();
  crew.add_engineer(callisto::crew::Engineer::default());
  let mut world = Entities::new();
  for (name, design, goal) in [
    ("Trader", "Gazelle", Goal::Escape),
    ("Second Trader", "Gazelle", Goal::Escape),
    ("Guard", "Gazelle", Goal::Destroy),
    ("No Jump Control", "Destroyer Escort - Chrysanthemum", Goal::Escape),
    ("Small Computer", "Gazelle", Goal::Escape),
  ] {
    world.add_ship(name.to_string(), at_rest, at_rest, &designs[design], Some(crew.clone()), None);
    world.ships.get_mut(name).unwrap().goal = Some(goal);
  }
  world.ships.get_mut("Small Computer").unwrap().current_computer = 5;
  world.ships.get_mut("Trader").unwrap().offline = [PowerSystem::Weapon(0)].into_iter().collect();
  let leaving = |ordered: Option<Goal>| -> Vec<String> {
    let mut names: Vec<String> = ruled(&world, ordered)
      .into_iter()
      .filter(|(_, intent)| !intent.engineering.is_empty())
      .map(|(name, _)| name)
      .collect();
    names.sort();
    names
  };
  assert_eq!(leaving(None), ["Second Trader", "Trader"], "each by her own goal");
  assert_eq!(leaving(Some(Goal::Escape)), ["Guard", "Second Trader", "Trader"]);
  assert!(leaving(Some(Goal::Destroy)).is_empty(), "orders replace her own goal");

  let orders = ruled(&world, None);
  assert!(orders["Trader"].flight.is_none(), "she launches nothing she would leave behind");
  assert!(orders["Guard"].flight.is_some());
  let mounts = &orders["Trader"].fire[0].weapons;
  assert!(
    !mounts.is_empty() && !mounts.contains(&0),
    "a mount switched off is not fired: {mounts:?}"
  );
}
