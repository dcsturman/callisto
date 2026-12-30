//! The orders that take several steps, walked end to end through the engine:
//! jumping out of a gravity well, keeping a point of computer free for a
//! hand-off, the captain's ranking, and jamming.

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

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use callisto::entity::Entity;
use callisto::software::SoftwareKind;
use callisto::tactics::{Boost, SensorVerb};
use callisto_rl::action::{side_intents, Choice, Head, HEADS, MASK_LEN};
use callisto_rl::encode::OBS_LEN;
use callisto_rl::game::{Control, Game, Scenario};
use callisto_rl::orders;

const DESIGNS: &str = "../callisto/ship_templates";

/// A Gazelle 120,000 km from a moon of 1,000 km radius, so 80,000 km inside
/// the 200,000 km she must reach to jump; a Threshing Oar far off as the
/// other side.
const WELL: &str = r#"{
  "metadata": {"name": "Well", "description": "A test."},
  "planets": [{"name": "Rock", "position": [0.0, 0.0, 0.0], "velocity": [0.0, 0.0, 0.0],
               "color": "!moon", "radius": 1000000.0, "mass": 1e21}],
  "ships": [
    {"name": "Leaver", "position": [120000000.0, 0.0, 0.0], "velocity": [0, 0, 0],
     "plan": [[[0, 0, 0], 50000]], "design": "Gazelle", "team": "Blue", "goal": "escape",
     "crew": {"pilot": 2, "sensors": [2], "engineers": [{"jump": 2, "power": 2, "maneuver": 2, "mechanic": 1}],
              "gunnery": [2, 2, 2, 1], "leadership": 2}},
    {"name": "Picket", "position": [0.0, 120000000.0, 0.0], "velocity": [0, 0, 0],
     "plan": [[[0, 0, 0], 50000]], "design": "Fleet Picket - Watchdog", "team": "Blue", "goal": "escape",
     "crew": {"pilot": 2, "sensors": [2], "engineers": [{"jump": 2, "power": 2, "maneuver": 2, "mechanic": 1}],
              "gunnery": [2, 2, 2, 2, 2], "leadership": 1}},
    {"name": "Oar", "position": [0.0, 10000000000.0, 0.0], "velocity": [0, 0, 0],
     "plan": [[[0, 0, 0], 50000]], "design": "Threshing Oar", "team": "Red"}
  ]
}"#;

fn well_game() -> Game {
  game_of(WELL, "well")
}

fn game_of(scenario: &str, tag: &str) -> Game {
  // Tests run at once, so each call writes a file of its own.
  static CALLS: AtomicUsize = AtomicUsize::new(0);
  let call = CALLS.fetch_add(1, Ordering::Relaxed);
  let path = std::env::temp_dir().join(format!("callisto-rl-{tag}-{}-{call}.json", std::process::id()));
  std::fs::write(&path, scenario).unwrap();
  let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  let scenario = runtime.block_on(async {
    callisto::ship::replace_ship_templates(callisto::ship::load_ship_templates_from_dir(DESIGNS).await.unwrap());
    Arc::new(Scenario::load(path.to_str().unwrap()).await.unwrap())
  });
  std::fs::remove_file(&path).unwrap();
  Game::new(scenario, &[Control::Agent, Control::Agent], 1, 40)
}

/// Every slot's choice: nothing, but for these heads on these ships.
fn choices(game: &Game, wanted: &[(&str, Head, i64)]) -> Vec<Choice> {
  game
    .slots()
    .iter()
    .map(|slot| {
      let mut choice: Choice = [0; HEADS];
      for (ship, head, value) in wanted {
        if slot.ship == *ship {
          choice[*head as usize] = *value;
        }
      }
      choice
    })
    .collect()
}

fn observe(game: &mut Game) {
  let slots = game.slots().len();
  let mut obs = vec![0.0; slots * OBS_LEN];
  let mut masks = vec![false; slots * MASK_LEN];
  game.observe_into(&mut obs, &mut masks);
}

/// Order `name` out every round and report the round she was clear and the
/// round she jumped.
fn withdraw(name: &str) -> (usize, usize) {
  let mut game = well_game();
  let mut cleared = None;
  for round in 0..40 {
    observe(&mut game);
    let view = game.view(0).clone();
    let leaver = view.own.iter().find(|ship| ship.get_name() == name).cloned();
    let Some(leaver) = leaver else {
      return (cleared.expect("she was clear before she jumped"), round);
    };
    let short = orders::well(&leaver, &view).map(|(short, _)| short);
    if short.is_none() && cleared.is_none() {
      cleared = Some(round);
    }
    println!(
      "{name} round {round}: {} km to clear, {:.0} m/s, offline {:?}, jump control {}, powered {}",
      short.map_or(0.0, |s| s / 1000.0).round(),
      leaver.get_velocity().x.hypot(leaver.get_velocity().y),
      leaver.offline(),
      leaver.running_level(SoftwareKind::JumpControl).is_some(),
      leaver.jump_powered()
    );
    game.step(&choices(&game, &[(name, Head::Jump, 1)]));
  }
  panic!("{name} never jumped");
}

/// Whether the Leaver may choose to withdraw, with her side given `goal`.
fn may_withdraw(goal: &str) -> bool {
  let mut game = game_of(&WELL.replace("\"escape\"", &format!("\"{goal}\"")), goal);
  let slots = game.slots().len();
  let mut obs = vec![0.0; slots * OBS_LEN];
  let mut masks = vec![false; slots * MASK_LEN];
  game.observe_into(&mut obs, &mut masks);
  let slot = game.slots().iter().position(|slot| slot.ship == "Leaver").unwrap();
  masks[slot * MASK_LEN + Head::Jump.offset() + 1]
}

/// Whether any of Blue's ships may choose to withdraw in the per-side
/// network's view, with the side given `goal`.
fn side_may_withdraw(goal: &str) -> bool {
  use callisto_rl::side::{offset, Buffers, FOES, FOE_FEATS, MASK_LEN, OWN, OWN_FEATS, PAIR_FEATS, SIDE_FEATS};
  let mut game = game_of(&WELL.replace("\"escape\"", &format!("\"{goal}\"")), &format!("side-{goal}"));
  let (mut own, mut foes, mut side) = (vec![0.0; OWN * OWN_FEATS], vec![0.0; FOES * FOE_FEATS], vec![0.0; SIDE_FEATS]);
  let (mut pairs, mut masks) = (vec![0.0; OWN * FOES * PAIR_FEATS], vec![false; OWN * MASK_LEN]);
  let mut buffers = Buffers {
    own: &mut own,
    foes: &mut foes,
    side: &mut side,
    pairs: &mut pairs,
    masks: &mut masks,
  };
  game.observe_side(0, &mut buffers);
  (0..OWN).any(|i| masks[i * MASK_LEN + offset(Head::Jump) + 1])
}

#[test]
fn only_an_escaping_side_may_withdraw() {
  assert!(may_withdraw("escape"), "escaping is what the withdrawal is for");
  assert!(side_may_withdraw("escape"), "the per-side network too");
  for goal in ["destroy", "hold", "raid"] {
    assert!(!may_withdraw(goal), "a side told to {goal} must not be able to leave");
    assert!(!side_may_withdraw(goal), "nor through the per-side network, told to {goal}");
  }
}

/// Whether the Leaver is gone after four rounds in which the network never
/// orders her out, starting `start` metres from the moon with the goal `goal`.
fn leaves_unordered(start: &str, goal: &str) -> bool {
  let scenario = WELL
    .replace("[120000000.0, 0.0, 0.0]", &format!("[{start}, 0.0, 0.0]"))
    .replace("\"escape\"", &format!("\"{goal}\""));
  let mut game = game_of(&scenario, &format!("unordered-{goal}"));
  for _ in 0..4 {
    observe(&mut game);
    let idle = choices(&game, &[]);
    game.step(&idle);
  }
  !game.world().ships.contains_key("Leaver")
}

#[test]
fn an_escaping_ship_that_is_clear_jumps_without_being_told() {
  const CLEAR: &str = "210000000.0";
  const INSIDE: &str = "120000000.0";
  assert!(leaves_unordered(CLEAR, "escape"));
  assert!(!leaves_unordered(INSIDE, "escape"), "she can't jump inside the limit");
  for goal in ["destroy", "hold", "raid"] {
    assert!(!leaves_unordered(CLEAR, goal), "a side told to {goal} stays");
  }
}

#[test]
fn an_escort_told_to_fight_stays_when_her_charge_leaves() {
  let scenario = WELL
    .replace("[120000000.0, 0.0, 0.0]", "[210000000.0, 0.0, 0.0]")
    .replace("[0.0, 120000000.0, 0.0]", "[0.0, 210000000.0, 0.0]")
    .replacen(
      "\"Fleet Picket - Watchdog\", \"team\": \"Blue\", \"goal\": \"escape\"",
      "\"Gazelle\", \"team\": \"Blue\", \"goal\": \"destroy\"",
      1,
    );
  let mut game = game_of(&scenario, "escort");
  for _ in 0..6 {
    observe(&mut game);
    let idle = choices(&game, &[]);
    game.step(&idle);
  }
  assert!(!game.world().ships.contains_key("Leaver"), "she goes by her own goal");
  assert!(game.world().ships.contains_key("Picket"), "and so does her escort");
}

#[test]
fn a_ship_ordered_out_climbs_clear_and_jumps() {
  let (cleared, jumped) = withdraw("Leaver");
  assert!(
    jumped <= cleared + 2,
    "a Gazelle has power to spare: she jumps as soon as she is clear"
  );
}

#[test]
fn a_ship_short_of_power_shuts_down_on_the_way_out() {
  // A Watchdog must shut down five weapons, her sensors and her drive, one
  // power check a round, to power the jump: started on the way out, so she
  // is ready soon after she is clear.
  let (cleared, jumped) = withdraw("Picket");
  assert!(jumped <= cleared + 4, "cleared in round {cleared}, jumped in round {jumped}");
}

#[test]
fn link_frees_a_point_and_fight_takes_it_back() {
  let mut game = well_game();
  let spare = |game: &Game| game.world().ships["Oar"].bandwidth_spare();
  observe(&mut game);
  assert_eq!(spare(&game), 0, "a Threshing Oar comes up with her computer full");
  game.step(&choices(&game, &[("Oar", Head::Computer, 1)]));
  observe(&mut game);
  assert!(spare(&game) > 0, "Link keeps a point free");
  game.step(&choices(&game, &[("Oar", Head::Computer, 0)]));
  observe(&mut game);
  assert_eq!(spare(&game), 0, "Fight loads her back up");
}

#[test]
fn the_captain_boosts_in_the_order_ranked() {
  let mut game = well_game();
  observe(&mut game);
  let view = game.view(0).clone();
  let slot = game.slots().iter().find(|slot| slot.ship == "Leaver").unwrap();
  let ship = view.own.iter().find(|ship| ship.get_name() == "Leaver").unwrap();
  // Detection first: a search for the Oar, not yet found, leads the list.
  let detection_first = orders::RANKINGS
    .iter()
    .position(|ranking| ranking[0] == orders::Focus::Detection)
    .unwrap();
  let mut choice: Choice = [0; HEADS];
  choice[Head::Captain as usize] = i64::try_from(detection_first).unwrap();
  let intents = side_intents(&[(ship, &choice, slot.picture())], &view);
  let boosts = &intents[0].1.boosts;
  assert!(
    matches!(boosts.first(), Some(Boost::Detection { target }) if target == "Oar"),
    "{boosts:?}"
  );
  assert!(boosts.iter().any(|boost| matches!(boost, Boost::Fire { .. })), "guns follow");
}

#[test]
fn the_first_operator_can_jam_a_contact() {
  let mut game = well_game();
  observe(&mut game);
  let view = game.view(0).clone();
  let slot = game.slots().iter().find(|slot| slot.ship == "Leaver").unwrap();
  let ship = view.own.iter().find(|ship| ship.get_name() == "Leaver").unwrap();
  let mut choice: Choice = [0; HEADS];
  choice[Head::Sensor1 as usize] = 1; // jam comms
  choice[Head::Lock as usize] = 1; // on the first enemy slot
  let intents = side_intents(&[(ship, &choice, slot.picture())], &view);
  assert_eq!(
    intents[0].1.sensors,
    vec![SensorVerb::JamComms {
      target: "Oar".to_string()
    }]
  );
}

#[test]
#[ignore = "a survey, for picking test designs"]
fn survey_jump_power() {
  let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  let templates = runtime.block_on(callisto::ship::load_ship_templates_from_dir(DESIGNS)).unwrap();
  let mut names: Vec<_> = templates.keys().collect();
  names.sort();
  for name in names {
    let design = &templates[name];
    if design.jump == 0 {
      continue;
    }
    let ship = callisto::ship::Ship::new(
      name.clone(),
      callisto::entity::Vec3::new(0.0, 0.0, 0.0),
      callisto::entity::Vec3::new(0.0, 0.0, 0.0),
      design,
      None,
      None,
    );
    if !ship.jump_powered() {
      println!("{name}: shut down {:?}", orders::shutdowns(&ship));
    }
  }
}

#[test]
fn a_withdrawal_called_off_brings_the_ship_back_up() {
  let mut game = well_game();
  let offline = |game: &Game| game.world().ships["Picket"].offline().to_vec();
  let programs = |game: &Game| {
    let mut kinds: Vec<String> = game.world().ships["Picket"]
      .software_running
      .iter()
      .map(|package| format!("{:?}", package.kind))
      .collect();
    kinds.sort();
    kinds
  };
  let loadout = programs(&game);
  for _ in 0..5 {
    observe(&mut game);
    game.step(&choices(&game, &[("Picket", Head::Jump, 1)]));
  }
  assert!(!offline(&game).is_empty(), "she has started shutting down");
  // She coasts clear as she calls it off, and an escaping ship that is clear
  // leaves. So these orders go in straight, past that rule.
  for _ in 0..10 {
    observe(&mut game);
    let view = game.view(0).clone();
    let slot = game.slots().iter().find(|slot| slot.ship == "Picket").unwrap();
    let ship = view.own.iter().find(|ship| ship.get_name() == "Picket").unwrap();
    let intents = side_intents(&[(ship, &[0; HEADS], slot.picture())], &view);
    game.step_intents(&intents);
  }
  assert!(
    offline(&game).is_empty(),
    "called off, everything is back: {:?}",
    offline(&game)
  );
  let picket = game.world().ships["Picket"].clone();
  assert!(
    picket.running_level(SoftwareKind::JumpControl).is_none(),
    "Jump Control stopped"
  );
  drop(picket);
  assert_eq!(programs(&game), loadout, "her programs as she started");
}
