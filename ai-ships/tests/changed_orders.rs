//! Orders given after a side's crews have already decided the round.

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

use ai_ships::commander::Commander;
use ai_ships::fleet::{Directive, FleetCommander};
use ai_ships::harness::apply;
use ai_ships::network::commander::built_in;
use ai_ships::observation::observe;
use callisto::action::ShipAction;
use callisto::server::{Dice, Server};
use callisto::ship::{load_ship_templates_from_dir, replace_ship_templates, Team};
use callisto::tactics;
use cgmath::InnerSpace;

const NEUTRALS: [&str; 3] = ["Kestrel's Errand", "Long Patience", "Sindal Prospect"];

/// The neutral ships' crews decide the round and give their orders.
async fn decide(server: &Server, commander: &mut FleetCommander) -> Vec<String> {
  let ships = NEUTRALS.map(str::to_string);
  let world = server.clone_entities().unwrap();
  let mut reports = Vec::new();
  for (ship, intent) in commander.decide(&observe(&world, &ships)).await {
    for request in tactics::orders(&world, &ship, &intent).unwrap() {
      apply(server, request);
    }
    reports.push(intent.rationale);
  }
  reports
}

/// How many attacks the neutral ships have queued.
fn attacks(server: &Server) -> usize {
  let world = server.clone_entities().unwrap();
  world
    .actions
    .iter()
    .filter(|(ship, _)| NEUTRALS.contains(&ship.as_str()))
    .flat_map(|(_, actions)| actions)
    .filter(|action| matches!(action, ShipAction::FireAction { .. }))
    .count()
}

/// The Salif scenario with its three neutral ships just handed to the AI, whose
/// crews have picked a target and queued their attacks.
async fn attacking() -> (Server, FleetCommander) {
  let templates = load_ship_templates_from_dir("../callisto/ship_templates").await.unwrap();
  replace_ship_templates(templates);
  let server = Server::new("changed-orders", "../callisto/scenarios/salif-corsair-at-the-limit.json")
    .await
    .with_dice(Dice::Seeded(1));
  // Two rounds with nobody aboard, so that the ships have found each other.
  for _ in 0..2 {
    server.play_round().unwrap();
  }
  for name in NEUTRALS {
    server.world().unwrap().ships.get_mut(name).unwrap().team = Some(Team::Gold);
  }

  let mut commander = FleetCommander::new(built_in().unwrap(), Directive::default());
  decide(&server, &mut commander).await;
  assert!(attacks(&server) > 0, "left to themselves, the crews attack");
  (server, commander)
}

/// Orders to hold fire and burn for Salif.
fn hold_fire_and_go() -> Directive {
  serde_json::from_str(
    r#"{"squadrons": [{"squadron": "*", "steps": [
    {"weapons": "hold_fire", "movement": {"mode": "burn", "toward": {"planet": "Salif"}}}]}]}"#,
  )
  .unwrap()
}

/// Three neutral ships are handed to the AI, which picks a target, and are
/// then told in the same round to hold fire and fly to Salif.
#[tokio::test]
async fn a_side_told_to_hold_fire_stops_firing_and_goes_where_it_is_sent() {
  let (server, mut commander) = attacking().await;
  commander.set_directive(hold_fire_and_go());
  for round in 0..3 {
    let reports = decide(&server, &mut commander).await;
    assert_eq!(attacks(&server), 0, "{round} rounds after the order");
    assert!(reports.iter().all(|report| !report.contains("firing on")), "{reports:?}");
    let world = server.clone_entities().unwrap();
    let burn = world.ships["Kestrel's Errand"].plan.first().0;
    assert!(burn.magnitude() > 9.0, "a 2 G ship burns at least 1 G");
    // Both traders have 1 G, and nobody fires on them.
    for name in ["Long Patience", "Sindal Prospect"] {
      let burn = world.ships[name].plan.first().0.magnitude();
      assert!(burn > 9.0, "{name} makes for Salif, not {burn} m/s²");
    }
    server.play_round().unwrap();
  }

  // Shot at in the round just played, a trader dodges in the next.
  server
    .world()
    .unwrap()
    .ships
    .get_mut("Sindal Prospect")
    .unwrap()
    .note_attack("Fair Dealing");
  decide(&server, &mut commander).await;
  let world = server.clone_entities().unwrap();
  assert_eq!(world.ships["Sindal Prospect"].get_dodge_thrust(), 1, "she dodges");
  assert!(
    world.ships["Long Patience"].plan.first().0.magnitude() > 9.0,
    "the other goes on"
  );

  // A quiet round later she makes for Salif again.
  server.play_round().unwrap();
  decide(&server, &mut commander).await;
  let world = server.clone_entities().unwrap();
  assert!(!world.ships["Sindal Prospect"].under_fire);
  assert!(world.ships["Sindal Prospect"].plan.first().0.magnitude() > 9.0);
}

/// Orders lost with the connection are given again over the next one, the
/// withdrawal of the old attacks included.
#[tokio::test]
async fn orders_lost_with_the_connection_still_stop_the_firing() {
  let (server, mut commander) = attacking().await;
  commander.set_directive(hold_fire_and_go());
  let ships = NEUTRALS.map(str::to_string);
  // Decided, and never delivered.
  commander.decide(&observe(&server.clone_entities().unwrap(), &ships)).await;
  assert!(attacks(&server) > 0);
  commander.reconnected();
  decide(&server, &mut commander).await;
  assert_eq!(attacks(&server), 0);
}
