//! The environment's two promises: any choice the masks allow is a legal
//! game, and a baseline's orders mean the same through the action space as
//! given straight.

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

use ai_ships::commander::{Close, Commander};
use callisto::entity::Entity;
use callisto::tactics::Posture;
use callisto_rl::action::{choice_of, side_intents, Choice, Head, HEADS, MASK_LEN};
use callisto_rl::batch::{Batch, Config, Outputs};
use callisto_rl::encode::OBS_LEN;
use callisto_rl::game::{Control, Game, Scenario};
use rand::{Rng, SeedableRng};

const DESIGNS: &str = "../callisto/ship_templates";

/// The training pool.
const POOL: [&str; 4] = [
  "../callisto/scenarios/Tessaly Crossing.json",
  "../callisto/scenarios/jupiter.json",
  "../callisto/scenarios/Marduk Encounter.json",
  "../callisto/scenarios/Thebus.json",
];

/// A choice drawn at random from what the mask allows, head by head.
fn random_choice(mask: &[bool], rng: &mut impl Rng) -> Choice {
  let mut choice: Choice = [0; HEADS];
  for (index, head) in Head::ALL.iter().enumerate() {
    let open: Vec<usize> = (0..head.size()).filter(|choice| mask[head.offset() + choice]).collect();
    assert!(!open.is_empty(), "{head:?} has no open choice");
    choice[index] = i64::try_from(open[rng.gen_range(0..open.len())]).unwrap();
  }
  choice
}

#[test]
fn random_play_is_legal() {
  let config = Config {
    scenarios: POOL.iter().map(ToString::to_string).collect(),
    designs: DESIGNS.to_string(),
    games: 8,
    max_rounds: 30,
    opponent: None,
    seed: 1,
    threads: 4,
    random_goals: 0.3,
    destroy_goals: 0.4,
    shaping: callisto_rl::game::Shaping::default(),
    variation: 0.0,
  };
  let mut batch = Batch::new(&config).expect("the pool loads");
  let slots = batch.slots();
  let mut obs = vec![0.0; slots * OBS_LEN];
  let mut masks = vec![false; slots * MASK_LEN];
  batch.observe(&mut obs, &mut masks);
  let mut rng = rand::rngs::SmallRng::seed_from_u64(7);
  let mut finished = Vec::new();
  for _ in 0..80 {
    let choices: Vec<i64> = masks.chunks(MASK_LEN).flat_map(|mask| random_choice(mask, &mut rng)).collect();
    let mut rewards = vec![0.0; slots];
    let mut dones = vec![false; slots];
    let mut terminal = vec![0.0; slots * OBS_LEN];
    let mut out = Outputs {
      obs: &mut obs,
      masks: &mut masks,
      rewards: &mut rewards,
      dones: &mut dones,
      terminal_obs: &mut terminal,
    };
    finished.extend(batch.step(&choices, &mut out));
    assert!(obs.iter().all(|x| x.is_finite() && x.abs() <= 1.5), "observations are scaled");
    assert!(rewards.iter().all(|r| r.is_finite() && r.abs() <= 1.5), "rewards are bounded");
  }
  assert!(!finished.is_empty(), "some games finish in 80 rounds");
  for game in &finished {
    let total: f32 = game.returns.iter().sum::<f32>();
    println!(
      "{} seed {}: {:?} in {} rounds, returns {:?}",
      game.scenario, game.seed, game.end, game.rounds, game.returns
    );
    assert!(
      game.returns.iter().all(|r| r.abs() <= 1.5),
      "a side's return is its goal's score and a little shaping: {:?} ({total})",
      game.returns
    );
  }
}

fn load(path: &str) -> Arc<Scenario> {
  let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  runtime.block_on(async {
    callisto::ship::replace_ship_templates(callisto::ship::load_ship_templates_from_dir(DESIGNS).await.unwrap());
    Arc::new(Scenario::load(path).await.unwrap())
  })
}

/// Every round of a game of `close` against `close`, `close`'s orders for the
/// first side put through the action heads and back must keep its decisions:
/// helm, lock, posture, dodge and assist, and fire whenever it fired (shared
/// out past overkill). The heads add what `close`
/// never orders (the captain's boosts, every engineer repairing), so whole
/// games are no longer identical; the decisions must be.
fn close_survives_the_heads(scenario: &Arc<Scenario>, seed: u64) -> usize {
  let controls = [Control::Agent, Control::Baseline("close".to_string())];
  let mut game = Game::new(Arc::clone(scenario), &controls, seed, 40);
  let mut close = Close;
  let mut checked = 0;
  loop {
    let slots = game.slots().len();
    let mut obs = vec![0.0; slots * OBS_LEN];
    let mut masks = vec![false; slots * MASK_LEN];
    game.observe_into(&mut obs, &mut masks);
    let view = game.view(0).clone();
    let intents = futures::executor::block_on(close.decide(&view));
    let decided: Vec<(&callisto::ship::Ship, Choice, callisto_rl::encode::Picture)> = game
      .slots()
      .iter()
      .filter_map(|slot| {
        let ship = view.own.iter().find(|ship| ship.get_name() == slot.ship)?;
        let (_, intent) = intents.iter().find(|(name, _)| *name == slot.ship)?;
        Some((ship, choice_of(intent, ship, slot.picture()), slot.picture().clone()))
      })
      .collect();
    let own: Vec<_> = decided.iter().map(|(ship, choice, picture)| (*ship, choice, picture)).collect();
    for (name, back) in side_intents(&own, &view) {
      let (_, given) = intents.iter().find(|(ship, _)| *ship == name).unwrap();
      let ship = view.own.iter().find(|ship| ship.get_name() == name).unwrap();
      assert_eq!(back.helm, given.helm, "{name}: helm");
      // Fire is shared out past overkill (see `action::share_fire`), so a
      // ship's guns may go to other targets than the one chosen, but she
      // still fires whenever she was told to, and only at enemies she sees.
      assert_eq!(back.fire.is_empty(), given.fire.is_empty(), "{name}: fire");
      for engage in &back.fire {
        assert!(
          view.enemies().iter().any(|contact| contact.name == engage.target),
          "{name}: fire at {}, not an enemy in contact",
          engage.target
        );
      }
      assert_eq!(back.sensors, given.sensors, "{name}: lock");
      let posture_now = callisto_rl::encode::posture_of(ship);
      let posture = given.posture.map_or(posture_now, |p| {
        [Posture::Silent, Posture::Passive, Posture::Active]
          .iter()
          .position(|q| *q == p)
          .unwrap()
      });
      assert_eq!(
        back.posture,
        Some([Posture::Silent, Posture::Passive, Posture::Active][posture]),
        "{name}: posture"
      );
      assert_eq!(
        back.evade,
        Some(given.evade.unwrap_or_else(|| ship.get_dodge_thrust())),
        "{name}: dodge"
      );
      assert_eq!(
        back.assist_gunners,
        Some(given.assist_gunners.unwrap_or_else(|| ship.get_assist_gunners())),
        "{name}: assist"
      );
      checked += 1;
    }
    let step = game.step_intents(&intents);
    if step.end.is_some() {
      return checked;
    }
  }
}

#[test]
fn close_keeps_its_decisions_through_the_heads() {
  for path in [POOL[0], POOL[2]] {
    let scenario = load(path);
    for seed in 1..=4 {
      let checked = close_survives_the_heads(&scenario, seed);
      assert!(checked > 0, "{path} seed {seed}: nothing checked");
    }
  }
}

#[test]
fn each_goal_scores_as_agreed() {
  use callisto::ship::Goal;
  use callisto_rl::game::{terminal, Ending, Escape, Tally};
  // Hull kept below half unless a test says otherwise, so cowardice is not in play.
  let tally = |dealt: f32, jumped: f32, holding: bool| Tally {
    dealt,
    escape: Escape {
      share: jumped,
      ..Escape::default()
    },
    holding,
    held: 0.0,
    kept: 0.4,
    enemy_escaping: false,
    enemy_escape: Escape::default(),
  };
  // A tally whose escape has, or has not, made its number, or kept enough alive.
  let with = |base: Tally, made: bool, alive: bool| Tally {
    escape: Escape {
      made,
      alive,
      ..base.escape
    },
    ..base
  };
  let none = tally(0.0, 0.0, false);
  // Destroy: running is nearly as bad as dying; a draw is as bad.
  assert!((terminal(Goal::Destroy, Ending::EnemyFled, &none) - 0.6).abs() < 1e-6);
  assert!((terminal(Goal::Destroy, Ending::WeFled, &none) + 0.9).abs() < 1e-6);
  assert!((terminal(Goal::Destroy, Ending::Draw, &none) + 1.0).abs() < 1e-6);
  // ...but damage done counts, however the loss came: a fight lost beats a
  // clock run out untouched. Not for a coward, who keeps -1.1.
  let fought = tally(0.5, 0.0, false);
  assert!((terminal(Goal::Destroy, Ending::WeDestroyed, &fought) + 0.6).abs() < 1e-6);
  assert!((terminal(Goal::Destroy, Ending::Draw, &fought) + 0.6).abs() < 1e-6);
  assert!((terminal(Goal::Destroy, Ending::WeFled, &fought) + 0.5).abs() < 1e-6);
  assert!((terminal(Goal::Destroy, Ending::WeFled, &Tally { kept: 0.8, ..fought }) + 1.1).abs() < 1e-6);
  // Nor for a side that waits out the clock with more than half its hull:
  // standing off is running by another name, whatever it dealt.
  assert!((terminal(Goal::Destroy, Ending::Draw, &Tally { kept: 0.8, ..fought }) + 1.1).abs() < 1e-6);
  assert!((terminal(Goal::Destroy, Ending::Draw, &Tally { kept: 0.8, ..none }) + 1.1).abs() < 1e-6);
  // Hold: a draw is good only while still holding; leaving the post, however
  // the game ends, is desertion; a stand fought out at the post earns back
  // some of the loss for the rounds held and the hull destroyed.
  assert!((terminal(Goal::Hold, Ending::Draw, &tally(0.0, 0.0, true)) - 1.0).abs() < 1e-6);
  assert!((terminal(Goal::Hold, Ending::Draw, &none) + 1.1).abs() < 1e-6);
  assert!((terminal(Goal::Hold, Ending::WeFled, &none) + 1.1).abs() < 1e-6);
  assert!((terminal(Goal::Hold, Ending::WeDestroyed, &tally(0.2, 0.0, false)) + 1.1).abs() < 1e-6);
  let stood = Tally {
    held: 0.4,
    ..tally(0.2, 0.0, true)
  };
  assert!((terminal(Goal::Hold, Ending::WeDestroyed, &stood) + 0.7).abs() < 1e-6);
  assert!((terminal(Goal::Hold, Ending::EnemyFled, &none) - 1.0).abs() < 1e-6);
  // Raid: the damage is the point, however the game ends.
  assert!((terminal(Goal::Raid, Ending::WeFled, &tally(0.3, 0.0, false)) - 0.6).abs() < 1e-6);
  assert!((terminal(Goal::Raid, Ending::WeFled, &tally(0.2, 0.0, false)) + 0.6).abs() < 1e-6);
  assert!((terminal(Goal::Raid, Ending::EnemyFled, &tally(0.2, 0.0, false)) + 0.6).abs() < 1e-6);
  assert!((terminal(Goal::Raid, Ending::Draw, &tally(0.2, 0.0, false)) + 1.0).abs() < 1e-6);
  // Escape: as the victory screen judges it. Escaped is a win; a draw with
  // enough still alive is a draw; anything less is a loss, softened a little
  // for each ship that got away.
  assert!((terminal(Goal::Escape, Ending::WeFled, &with(tally(0.0, 0.75, false), true, true)) - 1.0).abs() < 1e-6);
  assert!((terminal(Goal::Escape, Ending::WeFled, &none) + 1.0).abs() < 1e-6);
  assert!((terminal(Goal::Escape, Ending::WeDestroyed, &tally(0.0, 0.5, false)) + 0.75).abs() < 1e-6);
  assert!(terminal(Goal::Escape, Ending::Draw, &with(tally(0.0, 0.25, false), false, true)).abs() < 1e-6);
  assert!((terminal(Goal::Escape, Ending::Draw, &tally(0.0, 0.25, false)) + 0.875).abs() < 1e-6);
  // Cowardice: running with more than half the hull left, unless leaving is the goal.
  let healthy = Tally { kept: 0.8, ..none };
  assert!((terminal(Goal::Destroy, Ending::WeFled, &healthy) + 1.1).abs() < 1e-6);
  assert!((terminal(Goal::Hold, Ending::WeFled, &healthy) + 1.1).abs() < 1e-6);
  assert!((terminal(Goal::Raid, Ending::WeFled, &healthy) + 1.1).abs() < 1e-6);
  assert!((terminal(Goal::Raid, Ending::WeFled, &Tally { dealt: 0.3, ..healthy }) - 0.6).abs() < 1e-6);
  assert!(
    (terminal(
      Goal::Escape,
      Ending::WeFled,
      &with(
        Tally {
          escape: Escape {
            share: 1.0,
            ..Escape::default()
          },
          ..healthy
        },
        true,
        true
      )
    ) - 1.0)
      .abs()
      < 1e-6
  );
  // Against an escaping side, the escape's mirror, whatever this side's goal.
  let escaping = |share: f32, made: bool, alive: bool| Tally {
    enemy_escaping: true,
    enemy_escape: Escape { share, made, alive },
    ..none
  };
  assert!((terminal(Goal::Destroy, Ending::EnemyFled, &escaping(1.0, true, true)) + 1.0).abs() < 1e-6);
  assert!((terminal(Goal::Destroy, Ending::EnemyDestroyed, &escaping(0.0, false, false)) - 1.0).abs() < 1e-6);
  assert!(terminal(Goal::Destroy, Ending::Draw, &escaping(0.25, false, true)).abs() < 1e-6);
  for (share, made, alive, ending) in [
    (0.3, false, false, Ending::Draw),
    (0.5, false, false, Ending::EnemyFled),
    (0.25, false, true, Ending::Draw),
    (1.0, true, true, Ending::EnemyFled),
  ] {
    let ours_ending = if ending == Ending::EnemyFled {
      Ending::WeFled
    } else {
      ending
    };
    let ours = terminal(Goal::Escape, ours_ending, &with(tally(0.0, share, false), made, alive));
    let theirs = terminal(Goal::Destroy, ending, &escaping(share, made, alive));
    assert!((ours + theirs).abs() < 1e-6, "zero-sum: {ours} against {theirs}");
  }
}

#[test]
fn random_whole_side_play_is_legal() {
  use callisto_rl::side::{HEAD_SIZES, MASK_LEN as SIDE_MASK, OWN};
  use callisto_rl::side_batch::{SideBatch, Views, WIDTHS};
  let config = Config {
    scenarios: POOL.iter().map(ToString::to_string).collect(),
    designs: DESIGNS.to_string(),
    games: 8,
    max_rounds: 30,
    opponent: None,
    seed: 3,
    threads: 4,
    random_goals: 0.3,
    destroy_goals: 0.4,
    shaping: callisto_rl::game::Shaping::default(),
    variation: 0.0,
  };
  let mut batch = SideBatch::new(&config).expect("the pool loads");
  let entries = 2 * batch.games();
  let mut own = vec![0.0; entries * WIDTHS[0]];
  let mut foes = vec![0.0; entries * WIDTHS[1]];
  let mut side = vec![0.0; entries * WIDTHS[2]];
  let mut pairs = vec![0.0; entries * WIDTHS[3]];
  let mut masks = vec![false; entries * WIDTHS[4]];
  let mut views = Views {
    own: &mut own,
    foes: &mut foes,
    side: &mut side,
    pairs: &mut pairs,
    masks: &mut masks,
  };
  batch.observe(&mut views);
  let mut rng = rand::rngs::SmallRng::seed_from_u64(5);
  let mut finished = 0;
  for _ in 0..80 {
    // A random open choice per head, for every own-ship row of every entry.
    let mut choices = Vec::with_capacity(entries * OWN * HEADS);
    for mask in views.masks.chunks(SIDE_MASK) {
      let mut at = 0;
      for size in HEAD_SIZES {
        let open: Vec<usize> = (0..size).filter(|c| mask[at + c]).collect();
        assert!(!open.is_empty(), "every head has a choice");
        choices.push(i64::try_from(open[rng.gen_range(0..open.len())]).unwrap());
        at += size;
      }
    }
    let mut rewards = vec![0.0; entries];
    let mut dones = vec![false; entries];
    finished += batch.step(&choices, &mut views, &mut rewards, &mut dones).len();
    for buffer in [&*views.own, &*views.foes, &*views.side, &*views.pairs] {
      assert!(buffer.iter().all(|x| x.is_finite() && x.abs() <= 1.5), "views are scaled");
    }
  }
  assert!(finished > 0, "games finish");
}

/// Plays a batch of unlike fights on `threads` threads with random legal
/// choices, and returns everything each step gave back.
fn random_batch(threads: usize) -> Vec<String> {
  use callisto_rl::side::{HEAD_SIZES, MASK_LEN as SIDE_MASK, OWN};
  use callisto_rl::side_batch::{SideBatch, Views, WIDTHS};
  let config = Config {
    scenarios: [
      "gen:battle@2",
      "gen:skirmish@3",
      "gen:carrier@4",
      "gen:strike@1",
      POOL[0],
    ]
    .map(ToString::to_string)
    .to_vec(),
    designs: DESIGNS.to_string(),
    games: 10,
    max_rounds: 6,
    opponent: None,
    seed: 11,
    threads,
    random_goals: 0.3,
    destroy_goals: 0.4,
    shaping: callisto_rl::game::Shaping::default(),
    variation: 0.3,
  };
  let mut batch = SideBatch::new(&config).expect("the pool loads");
  let entries = 2 * batch.games();
  let mut buffers: Vec<Vec<f32>> = WIDTHS[..4].iter().map(|width| vec![0.0; entries * width]).collect();
  let mut masks = vec![false; entries * WIDTHS[4]];
  let [own, foes, side, pairs] = &mut buffers[..] else {
    unreachable!()
  };
  let mut views = Views {
    own,
    foes,
    side,
    pairs,
    masks: &mut masks,
  };
  batch.observe(&mut views);
  let mut rng = rand::rngs::SmallRng::seed_from_u64(13);
  let mut steps = Vec::new();
  for _ in 0..15 {
    let mut choices = Vec::with_capacity(entries * OWN * HEADS);
    for mask in views.masks.chunks(SIDE_MASK) {
      let mut at = 0;
      for size in HEAD_SIZES {
        let open: Vec<usize> = (0..size).filter(|c| mask[at + c]).collect();
        choices.push(i64::try_from(open[rng.gen_range(0..open.len())]).unwrap());
        at += size;
      }
    }
    let (mut rewards, mut dones) = (vec![0.0; entries], vec![false; entries]);
    let finished = batch.step(&choices, &mut views, &mut rewards, &mut dones);
    assert!(finished.is_sorted_by_key(|game| game.game), "in the batch's order");
    steps.push(format!(
      "{rewards:?} {dones:?} {finished:?} {:?} {:?} {:?} {:?} {:?}",
      views.own, views.foes, views.side, views.pairs, views.masks
    ));
  }
  steps
}

/// The order games are started in, and the threads they run on, change
/// nothing a step gives back.
#[test]
fn a_batch_is_the_same_on_any_number_of_threads() {
  let alone = random_batch(1);
  for threads in [2, 4] {
    let shared = random_batch(threads);
    let differs = alone.iter().zip(&shared).position(|(one, other)| one != other);
    assert_eq!(differs, None, "{threads} threads differ from this step on");
  }
}

/// A game queued another fight plays it when it next ends, and goes on
/// playing it; an entry that is neither loaded nor generated is refused.
#[test]
fn a_queued_fight_is_played_next() {
  use callisto_rl::side::{HEAD_SIZES, MASK_LEN as SIDE_MASK, OWN};
  use callisto_rl::side_batch::{SideBatch, Views, WIDTHS};
  let config = Config {
    scenarios: vec![POOL[0].to_string()],
    designs: DESIGNS.to_string(),
    games: 1,
    max_rounds: 3,
    opponent: None,
    seed: 7,
    threads: 1,
    random_goals: 0.0,
    destroy_goals: 0.0,
    shaping: callisto_rl::game::Shaping::default(),
    variation: 0.0,
  };
  let mut batch = SideBatch::new(&config).expect("the pool loads");
  assert!(batch.queue(0, "no such fight").is_err());
  assert!(batch.queue(1, "gen:skirmish@3").is_err(), "there is one game");
  batch.queue(0, "gen:skirmish@3").expect("a generated fight can be queued");
  let mut buffers: Vec<Vec<f32>> = WIDTHS[..4].iter().map(|width| vec![0.0; 2 * width]).collect();
  let mut masks = vec![false; 2 * WIDTHS[4]];
  let mut rng = rand::rngs::SmallRng::seed_from_u64(9);
  let mut played = Vec::new();
  while played.len() < 3 {
    let [own, foes, side, pairs] = &mut buffers[..] else {
      unreachable!()
    };
    let mut views = Views {
      own,
      foes,
      side,
      pairs,
      masks: &mut masks,
    };
    batch.observe(&mut views);
    let mut choices = Vec::with_capacity(2 * OWN * HEADS);
    for mask in views.masks.chunks(SIDE_MASK) {
      let mut at = 0;
      for size in HEAD_SIZES {
        let open: Vec<usize> = (0..size).filter(|c| mask[at + c]).collect();
        choices.push(i64::try_from(open[rng.gen_range(0..open.len())]).unwrap());
        at += size;
      }
    }
    let (mut rewards, mut dones) = (vec![0.0; 2], vec![false; 2]);
    played.extend(
      batch
        .step(&choices, &mut views, &mut rewards, &mut dones)
        .into_iter()
        .map(|finished| finished.scenario),
    );
  }
  assert_eq!(played, ["Tessaly Crossing", "gen:skirmish@3", "gen:skirmish@3"]);
}

/// Draws the generated fight `entry` names, plays it with random legal choices,
/// and returns what was seen and the world after every round.
fn random_game(entry: &str, seed: u64) -> Vec<String> {
  let mut game = Game::varied(load(entry), &[Control::Agent, Control::Agent], seed, 40, 0.3);
  let mut rng = rand::rngs::SmallRng::seed_from_u64(seed);
  let mut rounds = Vec::new();
  loop {
    let slots = game.slots().len();
    let mut obs = vec![0.0; slots * OBS_LEN];
    let mut masks = vec![false; slots * MASK_LEN];
    game.observe_into(&mut obs, &mut masks);
    let choices: Vec<Choice> = masks.chunks(MASK_LEN).map(|mask| random_choice(mask, &mut rng)).collect();
    let step = game.step(&choices);
    rounds.push(format!(
      "{obs:?} {:?} {}",
      step.rewards,
      serde_json::to_string(game.world()).unwrap()
    ));
    if step.end.is_some() {
      return rounds;
    }
  }
}

/// The same seed is the same game, round for round, in fights big enough for
/// ships to compete for a place on each other's sensor links.
#[test]
fn a_seed_always_gives_the_same_game() {
  for (kind, fight, seed) in [
    ("carrier", 4, 1),
    ("carrier", 8, 1),
    ("carrier", 8, 2),
    ("battle", 2, 2),
  ] {
    let entry = format!("gen:{kind}:{fight}");
    let first = random_game(&entry, seed);
    for _ in 0..3 {
      let again = random_game(&entry, seed);
      let differs = first.iter().zip(&again).position(|(one, other)| one != other);
      assert_eq!(differs, None, "{kind} {fight} differs from this round on");
      assert_eq!(first.len(), again.len(), "{kind} {fight} is the same length");
    }
  }
}
