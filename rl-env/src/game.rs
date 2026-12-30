//! One game of a scenario, between two sides, a round at a time: the unit
//! the batch steps.
//!
//! A side is played either by the network (its ships are *slots*, which take
//! a [`Choice`] each round) or by one of the baseline commanders, run here in
//! Rust. Orders go through `callisto::tactics` and are applied as the backend
//! applies a console's, exactly as in the harness, so a game here is a game
//! there.
//!
//! The reward is the objective in `docs/rl_plan.md`: destroy the other side
//! (+1) or drive it off (+0.6, judged by [`Retreats`], as the harness judges
//! it); be destroyed (-1) or run (-0.6). A draw -- the round limit with both
//! still in it, or both running at once -- counts as a loss for both (-1), so
//! stalling is never a goal and a side outmatched does better to leave. A small
//! shaping term each round pays for hull taken and charges for hull lost and
//! for time.

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::expect_used, clippy::wildcard_enum_match_arm, clippy::panic)]

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use ai_ships::commander::Commander;
use ai_ships::harness::{apply, hull_of, sides, Retreats};
use ai_ships::observation::{observe, Observation};
use callisto::entity::{Entities, Entity, Vec3};
use callisto::payloads::EffectMsg;
use callisto::server::{Dice, Server};
use callisto::ship::{Goal, Post, Ship};
use callisto::tactics::{self, EngineerVerb, Intent};
use cgmath::InnerSpace;
use rand::{Rng, SeedableRng};

use crate::action::{side_intents, Choice, MASK_LEN};
pub use crate::encode::{believed_hull, remember, side_goal};
use crate::encode::{encode_absent, encode_ship, Context, Memory, Picture, MAX_SHIPS, OBS_LEN};
use crate::history::History;

/// A scenario loaded once and played many times.
pub struct Scenario {
  pub name: String,
  pub entities: Entities,
  /// The two sides, in name order, and their ships.
  pub sides: [(String, Vec<String>); 2],
  /// Each game of it is fought beside a world, put there as the game opens
  /// (see [`crate::generate::add_worlds`]).
  pub worlds: bool,
}

impl Scenario {
  /// Load a scenario file. Designs must already be loaded.
  ///
  /// # Errors
  /// Returns an error if the file cannot be read, or the scenario does not
  /// have exactly two sides of at most [`MAX_SHIPS`] ships.
  pub async fn load(path: &str) -> Result<Self, String> {
    // A generated fight is named `gen:<kind>:<seed>` (see [`crate::generate`]).
    if let Some((kind, seed)) = crate::generate::Kind::parse_entry(path) {
      return Self::generated(path, kind, seed);
    }
    let entities = Entities::load_from_file_with_ship_templates(path, callisto::ship::get_ship_templates_snapshot())
      .await
      .map_err(|e| format!("{path}: {e}"))?;
    let name = std::path::Path::new(path)
      .file_stem()
      .map_or_else(|| path.to_string(), |stem| stem.to_string_lossy().into_owned());
    Self::from_entities(name, entities)
  }

  /// The fight a generated pool entry `name` draws for `seed`, from the
  /// designs loaded. It keeps the entry's name, so a game can tell it is
  /// generated and draw another (see [`Game::reset`]).
  ///
  /// # Errors
  /// Returns an error if the fight does not have two sides within
  /// [`MAX_SHIPS`] ships.
  pub fn generated(name: &str, kind: crate::generate::Kind, seed: u64) -> Result<Self, String> {
    let designs = callisto::ship::get_ship_templates_snapshot();
    Self::from_entities(name.to_string(), crate::generate::generate(kind, seed, &designs))
  }

  fn from_entities(name: String, entities: Entities) -> Result<Self, String> {
    let found: Vec<(String, Vec<String>)> = sides(&entities).into_iter().collect();
    let [a, b]: [(String, Vec<String>); 2] = found
      .try_into()
      .map_err(|found: Vec<_>| format!("{name}: {} sides, not two", found.len()))?;
    if let Some((side, ships)) = [&a, &b].into_iter().find(|(_, ships)| ships.len() > MAX_SHIPS) {
      return Err(format!("{name}: side {side} has {} ships, more than {MAX_SHIPS}", ships.len()));
    }
    Ok(Scenario {
      worlds: crate::generate::beside_a_world(&name),
      name,
      entities,
      sides: [a, b],
    })
  }
}

/// Who plays a side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
  /// The network: every ship is a slot.
  Agent,
  /// A baseline commander, by name (`close`, `hold`, `idle`, `random`).
  Baseline(String),
}

/// How a game ended, from the first side's point of view where it matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
  /// This side has no ship left in play, and none of them jumped.
  Destroyed { side: usize },
  /// This side ran: its ships jumped, or opened the range past Distant and
  /// kept going while the other side could still fight.
  Fled { side: usize },
  /// Both sides wiped out, or both ran, or the round limit: scored on hull.
  Draw,
}

/// How a game ended, for one side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
  EnemyDestroyed,
  EnemyFled,
  /// The round limit with both still in it, both running at once, or both
  /// wiped out.
  Draw,
  WeFled,
  WeDestroyed,
}

/// What a side did over a game, for the goals that need more than how it
/// ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tally {
  /// The share of the enemy's hull destroyed.
  pub dealt: f32,
  /// How the side's escape stands, if escaping is its goal.
  pub escape: Escape,
  /// At least one of the side's ships is within its post's radius of the
  /// post (the scenario's, or by default [`HOLD_RADIUS`] of where the side
  /// started), as of the last round it had a ship in play: a side destroyed
  /// at its post still held it.
  pub holding: bool,
  /// The share of the game's rounds a side whose goal is Hold spent holding.
  pub held: f32,
  /// The share of its own hull the side has left, ships that jumped out
  /// counted at the hull they left with.
  pub kept: f32,
  /// The enemy's goal is Escape.
  pub enemy_escaping: bool,
  /// How the enemy's escape stands.
  pub enemy_escape: Escape,
}

/// How a side's escape stands, as the game's victory screen judges it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Escape {
  /// The share of the side's ships that jumped out safely: a misjump is no
  /// escape.
  pub share: f32,
  /// Escaped: enough of its ships got away (the scenario's `escape_needed`,
  /// or more than two-thirds).
  pub made: bool,
  /// Enough are still alive, counting those that got away, to make the
  /// number: time running out is then a draw.
  pub alive: bool,
}

/// Inside a failed escape, what each ship that got away is still worth, as a
/// share of the side: three of four away is a loss, but a better one than
/// none, and the network should learn so.
pub const ESCAPE_SHARE_CREDIT: f32 = 0.5;

/// How many of a side's `ships` must get away for it to have escaped, as the
/// game's victory screen judges it: the scenario's number, or more than
/// two-thirds of them.
#[must_use]
pub fn escape_needed(ships: usize, scenario_needed: Option<u32>) -> usize {
  scenario_needed.map_or(2 * ships / 3 + 1, |needed| needed as usize).min(ships)
}

/// How far from its post a side may be and still hold it, unless its
/// scenario says otherwise: the edge of Long range.
pub const HOLD_RADIUS: f64 = 25_000_000.0;
/// The share of the enemy's hull a raid must destroy to have done its job.
pub const RAID_DAMAGE: f32 = 0.25;
/// Running while above this share of its hull, when the goal is not to run,
/// is cowardice: it scores [`COWARDICE`], worse than being destroyed.
pub const COWARD_HULL: f32 = 0.5;
pub const COWARDICE: f32 = -1.1;
/// A Hold side destroyed at its post earns back up to this for the rounds it
/// held and this again for the enemy hull it destroyed: a hopeless stand,
/// fought out, beats running.
pub const STAND_CREDIT: f32 = 0.5;
/// A Destroy side that loses earns back this times the share of the enemy's
/// hull it destroyed, however the loss came: damage done counts for more
/// than running. Without it every Destroy loss scores about -1, a loss put
/// off is worth more than one fought (future scores count for 0.99 a
/// round), and an outgunned side runs out the clock instead of fighting.
/// Running with more than half the hull left stays [`COWARDICE`].
pub const DEALT_CREDIT: f32 = 0.8;

/// The end-of-game reward for one side, by its goal.
///
/// | Outcome          | Destroy | Hold                    | Raid                          | Escape      |
/// |------------------|---------|-------------------------|-------------------------------|-------------|
/// | Enemy destroyed  | +1      | +1                      | +1                            | +1          |
/// | Enemy fled       | +0.6    | +1                      | +0.6 if 25% dealt, else -0.6  | escape rule |
/// | Draw             | -1      | +1 if holding, else -1.1 | +0.6 if 25% dealt, else -1   | escape rule |
/// | We fled          | -0.9    | -1.1                    | +0.6 if 25% dealt, else -0.6  | escape rule |
/// | ...above half hull | -1.1  | -1.1                    | +0.6 if 25% dealt, else -1.1  | escape rule |
/// | Draw above half hull | -1.1 | +1 if holding, else -1.1 | +0.6 if 25% dealt, else -1   | escape rule |
/// | We were destroyed| -1      | -1 + stand credit if holding, else -1.1 | -1             | escape rule |
///
/// Under Destroy, every loss but cowardice earns back [`DEALT_CREDIT`] times
/// the share of the enemy's hull destroyed (not shown above).
///
/// The escape rule is the victory screen's: +1 if the side escaped (enough
/// ships got away safely); 0 if the game was drawn with enough of them still
/// alive, counting those away; otherwise a loss, -1 plus
/// [`ESCAPE_SHARE_CREDIT`] times the share that got away. Against an
/// escaping side, any goal scores the mirror. Under Destroy, running is
/// nearly as bad as dying: leaving is for goals that allow it. Running with
/// more than half its hull left, unless leaving is the goal or the raid is
/// done, is cowardice, and worse than dying.
/// Under Hold, any loss away from the post is desertion and scores
/// [`COWARDICE`]; a side destroyed at its post earns [`STAND_CREDIT`] times
/// the share of rounds it held plus the same times the hull it destroyed.
/// Without that difference every Hold loss scores -1, and putting it off by
/// running is worth more than fighting.
#[must_use]
pub fn terminal(goal: Goal, ending: Ending, tally: &Tally) -> f32 {
  // Against a side trying to escape, the score is the escape's mirror: each
  // ship that gets away costs this side what it earns the other. (Destroy
  // would pay 0.6 for letting them all jump.)
  if tally.enemy_escaping && goal != Goal::Escape {
    return if tally.enemy_escape.made {
      -1.0
    } else if ending == Ending::Draw && tally.enemy_escape.alive {
      0.0
    } else {
      1.0 - ESCAPE_SHARE_CREDIT * tally.enemy_escape.share
    };
  }
  let coward = ending == Ending::WeFled && tally.kept > COWARD_HULL;
  match goal {
    Goal::Destroy => match ending {
      Ending::EnemyDestroyed => 1.0,
      Ending::EnemyFled => 0.6,
      Ending::WeFled if coward => COWARDICE,
      // Waiting out the clock with the hull to fight is running by another
      // name: a side sent to destroy that never closes scores as a coward.
      // Without it a loss put off to the last round is worth more than one
      // fought, and a side facing a stronger holder stands off and draws.
      Ending::Draw if tally.kept > COWARD_HULL => COWARDICE,
      Ending::WeFled => -0.9 + DEALT_CREDIT * tally.dealt,
      Ending::Draw | Ending::WeDestroyed => -1.0 + DEALT_CREDIT * tally.dealt,
    },
    Goal::Hold => match ending {
      Ending::EnemyDestroyed | Ending::EnemyFled => 1.0,
      // Holding the post to the end is a win, as good as destroying the
      // enemy: the attacker had to take it and did not. Anything less and a
      // stronger holder charges out rather than wait at its post.
      Ending::Draw if tally.holding => 1.0,
      Ending::WeDestroyed if tally.holding => -1.0 + STAND_CREDIT * (tally.held + tally.dealt),
      Ending::Draw | Ending::WeFled | Ending::WeDestroyed => COWARDICE,
    },
    Goal::Raid => {
      let done = tally.dealt >= RAID_DAMAGE;
      match ending {
        Ending::EnemyDestroyed => 1.0,
        Ending::WeDestroyed => -1.0,
        _ if done => 0.6,
        Ending::WeFled if coward => COWARDICE,
        Ending::EnemyFled | Ending::WeFled => -0.6,
        Ending::Draw => -1.0,
      }
    }
    Goal::Escape => match ending {
      Ending::EnemyDestroyed => 1.0,
      _ if tally.escape.made => 1.0,
      Ending::Draw if tally.escape.alive => 0.0,
      _ => -1.0 + ESCAPE_SHARE_CREDIT * tally.escape.share,
    },
  }
}

/// The goals a side can be given at random: Escape only if every ship has a
/// jump drive.
fn goals_open_to(ships: &[&Ship]) -> Vec<Goal> {
  let mut goals = vec![Goal::Destroy, Goal::Hold, Goal::Raid];
  if ships.iter().all(|ship| ship.design.jump > 0) {
    goals.push(Goal::Escape);
  }
  goals
}

/// Shaping, per round: this times hull share taken less hull share lost.
pub const SHAPING: f32 = 0.1;
/// Shaping, per round: the cost of time.
pub const ROUND_COST: f32 = 0.002;

/// Shaping beyond the hull term, for what wins fights rather than what
/// scratches paint: both off unless a run sets them.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Shaping {
  /// Per round, this times the share of the enemy's ships destroyed, less
  /// the share of ours.
  pub kills: f32,
  /// Per round, this times the share of the enemy's firepower taken out, less
  /// the share of ours. See [`firepower`].
  pub firepower: f32,
  /// Per round, this to a side whose goal is Hold while one of its ships is
  /// within its post's radius of the post: holding pays as it goes,
  /// not only in a draw at the end.
  pub hold: f32,
}

/// Gunners assumed for firepower, on both sides alike: the skill the models
/// are told to assume of an enemy.
const FIREPOWER_GUNNERY: i32 = 2;

/// How hard `ship` can hit: the hull damage her working offensive guns are
/// expected to do in a round at the band that suits her best, averaged over
/// `foes`, the enemy fleet as it began. Against each foe it is capped at that
/// foe's hull, since damage past a kill is wasted: a big gun aimed at a
/// fighter is worth the fighter, not the gun. Guns knocked out by a critical
/// or powered down count nothing; hull damage alone takes nothing away, so
/// this falls in steps, a little at a weapons critical and all at once at a
/// kill.
#[must_use]
pub fn firepower(ship: &Ship, foes: &[Ship]) -> f32 {
  if foes.is_empty() {
    return 0.0;
  }
  let total: f64 = foes
    .iter()
    .map(|foe| {
      callisto::tactics::engagement(ship, foe, &|_| FIREPOWER_GUNNERY, foe.get_current_armor())
        .iter()
        .map(|odds| odds.expected_damage)
        .fold(0.0, f64::max)
        .min(f64::from(foe.current_hull))
    })
    .sum();
  (total / foes.len() as f64) as f32
}

/// What a round brought each side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
  pub rewards: [f32; 2],
  /// Set when the game is over.
  pub end: Option<End>,
}

struct Side {
  name: String,
  ships: Vec<String>,
  control: Control,
  commander: Option<Box<dyn Commander>>,
  memory: Memory,
  hull_at_start: u32,
  hull_last: u32,
  /// What the side is trying to do.
  goal: Goal,
  /// The goal drawn for all the side's ships in place of their own; `None`
  /// if they keep the scenario's.
  drawn_goal: Option<Goal>,
  /// The middle of the side's ships at the start, for Hold.
  start: Vec3,
  /// Where the side holds, if its scenario says: a body or a point, as its
  /// ships' `post`. Without one it holds `start`.
  post: Option<Post>,
  /// How close to its post, in metres, counts as holding it.
  post_radius: f64,
  /// Whether a ship was within `post_radius` of the post, as of the last
  /// round the side had one in play.
  at_post: bool,
  /// Rounds the side has held, if its goal is Hold.
  held_rounds: u32,
  /// What the side remembers from the last round.
  history: History,
  /// The enemy fleet as it began, which firepower is measured against.
  foes_at_start: Vec<Ship>,
  firepower_at_start: f32,
  firepower_last: f32,
  /// Ships still in the game (jumped out counts), as of last round.
  ships_last: usize,
}

/// One slot: an agent ship, and the picture her last observation was made
/// from.
#[derive(Debug, Clone)]
pub struct Slot {
  pub side: usize,
  pub ship: String,
  picture: Picture,
}

impl Slot {
  /// Which ship was in which slot when this one last looked.
  #[must_use]
  pub fn picture(&self) -> &Picture {
    &self.picture
  }
}

/// One game in progress.
pub struct Game {
  scenario: Arc<Scenario>,
  server: Server,
  sides: [Side; 2],
  slots: Vec<Slot>,
  /// Ships that jumped out, and the hull they left with.
  departed: HashMap<String, u32>,
  /// The world and each side's view as last observed: what this round's
  /// orders are given against.
  world: Entities,
  views: [Observation; 2],
  /// Which ship is which token, for each side, as last observed whole.
  tokens: [crate::side::Tokens; 2],
  pub rounds: u32,
  pub max_rounds: u32,
  pub seed: u64,
  /// Baselines playing network sides; see [`Game::stand_in`].
  stand_ins: [Option<String>; 2],
  /// Who has run, as the harness judges it.
  retreats: Retreats,
  rosters: BTreeMap<String, Vec<String>>,
  /// The shares of games where every side destroys (holders aside), and
  /// where goals are drawn at random; see [`Game::with_goals`].
  goal_mix: (f32, f32),
  shaping: Shaping,
  /// How much each game's opening is varied; see [`varied`].
  variation: f64,
  /// The firepower of each ship that jumped out, as she left.
  departed_firepower: HashMap<String, f32>,
  /// How many ships have flown into a planet or a moon this game.
  pub crashes: u32,
}

/// Opens a game of `scenario`.
///
/// # Arguments
/// * `scenario` - The fight.
/// * `seed` - The game's seed, for its opening and its dice.
/// * `variation` - How much to vary the opening: see [`varied`].
///
/// # Returns
/// The game, before its first round.
fn server_for(scenario: &Scenario, seed: u64, variation: f64) -> Server {
  let opening = varied(scenario, variation, seed);
  Server::from_scenario(&format!("rl-{seed}"), &opening).with_dice(Dice::Seeded(seed))
}

/// Fastest drift a varied opening gives a fleet, metres a second, at full
/// variation.
const MAX_DRIFT: f64 = 1000.0;

/// The scenario's opening, varied for one game so that training never sees
/// the same layout twice: with `amount` 0.3, the fleets' distance apart is
/// scaled by up to 30% either way, the second fleet is shifted sideways by up
/// to 15% of that distance, each fleet's formation is turned about its own
/// middle by up to 27 degrees, and each fleet is given a drift of up to 300 m/s.
/// Planets stay where they are. `amount` 0 is the scenario as written.
///
/// A fight beside a world has its world put in once the fleets are where
/// they open, so it is drawn afresh for every game.
fn varied(scenario: &Scenario, amount: f64, seed: u64) -> Entities {
  let mut opening = varied_fleets(scenario, amount, seed);
  if scenario.worlds {
    crate::generate::add_worlds(&mut opening, &scenario.sides, seed);
  }
  opening
}

fn varied_fleets(scenario: &Scenario, amount: f64, seed: u64) -> Entities {
  use cgmath::{Matrix3, Rad};
  let mut opening = scenario.entities.deep_copy().expect("the scenario has dangling references");
  if amount <= 0.0 {
    return opening;
  }
  let mut rng = rand::rngs::SmallRng::seed_from_u64(seed ^ 0x5741_2757);
  let middle = |names: &[String]| {
    let ships: Vec<Vec3> = names
      .iter()
      .filter_map(|name| opening.ships.get(name))
      .map(callisto::entity::Entity::get_position)
      .collect();
    ships.iter().fold(Vec3::new(0.0, 0.0, 0.0), |sum, at| sum + at) / ships.len().max(1) as f64
  };
  let from = [middle(&scenario.sides[0].1), middle(&scenario.sides[1].1)];
  let apart = from[1] - from[0];
  let across = {
    let flat = apart.cross(Vec3::unit_z());
    if flat.magnitude() > 1.0 {
      flat
    } else {
      apart.cross(Vec3::unit_x())
    }
  };
  let sideways = if across.magnitude() > 0.0 {
    across.normalize() * apart.magnitude() * 0.5 * rng.gen_range(-amount..=amount)
  } else {
    Vec3::new(0.0, 0.0, 0.0)
  };
  let to = [
    from[0],
    from[0] + apart * (1.0 + rng.gen_range(-amount..=amount)) + sideways,
  ];
  for (side, (_, names)) in scenario.sides.iter().enumerate() {
    let turn = Matrix3::from_angle_z(Rad(rng.gen_range(-amount..=amount) * std::f64::consts::FRAC_PI_2));
    let heading = Vec3::new(rng.gen_range(-1.0..=1.0), rng.gen_range(-1.0..=1.0), rng.gen_range(-1.0..=1.0));
    let drift = if heading.magnitude() > 0.0 {
      heading.normalize() * MAX_DRIFT * amount * rng.gen_range(0.0..=1.0)
    } else {
      Vec3::new(0.0, 0.0, 0.0)
    };
    for name in names {
      let Some(ship) = opening.ships.get_mut(name) else {
        continue;
      };
      let at = ship.get_position();
      let moving = ship.get_velocity();
      ship.set_position(to[side] + turn * (at - from[side]));
      ship.set_velocity(turn * moving + drift);
    }
  }
  opening
}

fn entities(server: &Server) -> Entities {
  server.clone_entities().expect("the game's world can be read")
}

/// Whether `name` is in a berth of one of the world's carriers: off the
/// plot, but still the side's ship.
fn aboard(world: &Entities, name: &str) -> bool {
  world
    .ships
    .values()
    .any(|ship| ship.embarked.iter().any(|craft| craft.get_name() == name))
}

fn present(world: &Entities, ships: &[String]) -> Vec<String> {
  ships.iter().filter(|ship| world.ships.contains_key(*ship)).cloned().collect()
}

impl Game {
  /// A new game of `scenario`, with `controls` for its two sides in name order.
  ///
  /// # Panics
  /// Panics if a baseline is not one the commander module knows.
  #[must_use]
  pub fn new(scenario: Arc<Scenario>, controls: &[Control; 2], seed: u64, max_rounds: u32) -> Self {
    Self::varied(scenario, controls, seed, max_rounds, 0.0)
  }

  /// [`Game::new`], with the opening varied by `variation` (see [`varied`]).
  ///
  /// # Panics
  /// As [`Game::new`].
  #[must_use]
  pub fn varied(scenario: Arc<Scenario>, controls: &[Control; 2], seed: u64, max_rounds: u32, variation: f64) -> Self {
    // A scenario with a round limit ends there: its holder has won if it is
    // still at its post.
    let limit = scenario
      .entities
      .metadata
      .rounds
      .map_or(max_rounds, |rounds| rounds.min(max_rounds));
    let server = server_for(&scenario, seed, variation);
    let world = entities(&server);
    let fleets: [Vec<Ship>; 2] = [0, 1].map(|index| {
      scenario.sides[index]
        .1
        .iter()
        .filter_map(|ship| world.ships.get(ship))
        .cloned()
        .collect()
    });
    let sides = [0, 1].map(|index| {
      let (name, ships) = &scenario.sides[index];
      let control = controls[index].clone();
      let commander = match &control {
        Control::Agent => None,
        Control::Baseline(name) => {
          Some(crate::commander::named(name, seed).unwrap_or_else(|| panic!("no baseline {name}")))
        }
      };
      let hull = hull_of(&world, ships);
      let own = &fleets[index];
      let start = own
        .iter()
        .map(Entity::get_position)
        .fold(Vec3::new(0.0, 0.0, 0.0), |sum, at| sum + at)
        / own.len().max(1) as f64;
      // The first of the side's ships to name a post names the side's.
      let posted = own.iter().find(|ship| ship.post.is_some());
      Side {
        name: name.clone(),
        ships: ships.clone(),
        control,
        commander,
        memory: Memory::new(),
        hull_at_start: hull,
        hull_last: hull,
        goal: side_goal(own),
        drawn_goal: None,
        start,
        post: posted.and_then(|ship| ship.post.clone()),
        post_radius: posted.and_then(|ship| ship.post_radius).map_or(HOLD_RADIUS, |km| km * 1000.0),
        at_post: true,
        held_rounds: 0,
        history: History::default(),
        foes_at_start: fleets[1 - index].clone(),
        firepower_at_start: 0.0,
        firepower_last: 0.0,
        ships_last: own.len(),
      }
    });
    let slots = sides
      .iter()
      .enumerate()
      .filter(|(_, side)| side.control == Control::Agent)
      .flat_map(|(index, side)| {
        side.ships.iter().map(move |ship| Slot {
          side: index,
          ship: ship.clone(),
          picture: Picture::default(),
        })
      })
      .collect();
    let views = [0, 1].map(|index| observe(&world, &present(&world, &sides[index].ships)));
    let scenario_rosters: BTreeMap<String, Vec<String>> = scenario.sides.iter().cloned().collect();
    Game {
      scenario,
      server,
      sides,
      slots,
      departed: HashMap::new(),
      world,
      views,
      tokens: Default::default(),
      rounds: 0,
      max_rounds: limit,
      seed,
      stand_ins: [None, None],
      retreats: Retreats::default(),
      rosters: scenario_rosters,
      goal_mix: (0.0, 0.0),
      variation,
      shaping: Shaping::default(),
      departed_firepower: HashMap::new(),
      crashes: 0,
    }
  }

  /// Shape each round's reward with `shaping` from now on, on top of the
  /// hull term.
  #[must_use]
  pub fn with_shaping(mut self, shaping: Shaping) -> Self {
    self.shaping = shaping;
    for side in 0..2 {
      let firepower = self.side_firepower(side);
      self.sides[side].firepower_at_start = firepower;
      self.sides[side].firepower_last = firepower;
    }
    self
  }

  /// A side's firepower now, ships that jumped out at what they had as they
  /// left. Measured only when the shaping uses it.
  fn side_firepower(&self, side: usize) -> f32 {
    if self.shaping.firepower == 0.0 {
      return 0.0;
    }
    let state = &self.sides[side];
    state
      .ships
      .iter()
      .map(|name| {
        self.world.ships.get(name).map_or_else(
          || self.departed_firepower.get(name).copied().unwrap_or(0.0),
          |ship| firepower(ship, &state.foes_at_start),
        )
      })
      .sum()
  }

  /// Draw each game's goals from now on: in a `destroy` share of games every
  /// side's goal is Destroy, but for a side whose scenario has it hold, which
  /// keeps Hold; in a `random` share each side gets a goal drawn at random;
  /// otherwise the scenario's own. Destroy is what wins games outright, so
  /// most games train it; the rest keep the network knowing what the other
  /// goals mean.
  #[must_use]
  pub fn with_goals(mut self, destroy: f32, random: f32) -> Self {
    self.goal_mix = (destroy, random);
    self.draw_goals();
    self
  }

  fn draw_goals(&mut self) {
    let (destroy, random) = self.goal_mix;
    let mut rng = rand::rngs::SmallRng::seed_from_u64(self.seed ^ 0x6F41_5EED);
    let roll = rng.gen::<f32>();
    if roll < destroy {
      for side in &mut self.sides {
        if side.goal != Goal::Hold && side.goal != Goal::Escape {
          side.goal = Goal::Destroy;
          side.drawn_goal = Some(Goal::Destroy);
        }
      }
    } else if roll < destroy + random {
      for side in &mut self.sides {
        let ships: Vec<&Ship> = self
          .views
          .iter()
          .flat_map(|view| view.own.iter())
          .filter(|ship| side.ships.iter().any(|name| name == ship.get_name()))
          .collect();
        let open = goals_open_to(&ships);
        side.goal = open[rng.gen_range(0..open.len())];
        side.drawn_goal = Some(side.goal);
      }
    }
  }

  /// Each side's goal.
  #[must_use]
  pub fn goals(&self) -> [Goal; 2] {
    [self.sides[0].goal, self.sides[1].goal]
  }

  /// The same scenario and sides again, from the start, with a new seed. A
  /// kind of fight drawn afresh each game ([`crate::generate::Kind::redrawn`])
  /// is drawn again, unless its entry keeps one fight
  /// ([`crate::generate::fixed`]).
  ///
  /// # Panics
  /// Panics if a redrawn fight does not have two sides within [`MAX_SHIPS`].
  pub fn reset(&mut self, seed: u64) {
    let controls = [self.sides[0].control.clone(), self.sides[1].control.clone()];
    let stand_ins = self.stand_ins.clone();
    let (destroy, random) = self.goal_mix;
    let shaping = self.shaping;
    // A kind of fight drawn afresh each game is drawn again here, from its
    // entry's seed and this game's together; one fight kept as drawn is not.
    let name = &self.scenario.name;
    let scenario = match crate::generate::Kind::parse_entry(name) {
      Some((kind, entry)) if kind.redrawn() && !crate::generate::fixed(name) => Arc::new(
        Scenario::generated(name, kind, entry ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15))
          .unwrap_or_else(|e| panic!("redrawing a generated fight: {e}")),
      ),
      _ => Arc::clone(&self.scenario),
    };
    *self = Game::varied(scenario, &controls, seed, self.max_rounds, self.variation)
      .with_goals(destroy, random)
      .with_shaping(shaping);
    for (side, stand_in) in stand_ins.into_iter().enumerate() {
      self.stand_in(side, stand_in);
    }
  }

  /// Start again with `seed` on another fight, `scenario`, keeping who plays
  /// each side, the stand-ins and the goal mix: as [`Game::reset`] does with
  /// the game's own.
  ///
  /// # Arguments
  /// * `scenario` - The fight to play from now on, later resets included.
  /// * `seed` - The new game's seed.
  ///
  /// # Panics
  /// As [`Game::reset`].
  pub fn reset_to(&mut self, scenario: Arc<Scenario>, seed: u64) {
    self.scenario = scenario;
    self.reset(seed);
  }

  /// Hand a network side to a baseline, by name, or back to the network
  /// with `None`. The side's slots stay, so the batch keeps its shape; their
  /// choices are ignored while a baseline plays. Kept across resets.
  ///
  /// # Panics
  /// Panics if the baseline is not one the commander module knows.
  pub fn stand_in(&mut self, side: usize, baseline: Option<String>) {
    let commander = match (&self.sides[side].control, &baseline) {
      (Control::Baseline(name), None) => {
        Some(crate::commander::named(name, self.seed).unwrap_or_else(|| panic!("no baseline {name}")))
      }
      (_, Some(name)) => Some(crate::commander::named(name, self.seed).unwrap_or_else(|| panic!("no baseline {name}"))),
      (Control::Agent, None) => None,
    };
    self.sides[side].commander = commander;
    self.stand_ins[side] = baseline;
  }

  /// The baseline standing in for each side, if any.
  #[must_use]
  pub fn stand_ins(&self) -> &[Option<String>; 2] {
    &self.stand_ins
  }

  #[must_use]
  pub fn slots(&self) -> &[Slot] {
    &self.slots
  }

  #[must_use]
  pub fn scenario(&self) -> &Scenario {
    &self.scenario
  }

  #[must_use]
  pub fn side_name(&self, side: usize) -> &str {
    &self.sides[side].name
  }

  /// The world as it stands.
  #[must_use]
  pub fn world(&self) -> &Entities {
    &self.world
  }

  /// One side's view, as last observed.
  #[must_use]
  pub fn view(&self, side: usize) -> &Observation {
    &self.views[side]
  }

  /// Where side `side` holds now: its post, wherever that body has got to,
  /// or the middle of where its ships started.
  #[must_use]
  pub fn post_of(&self, side: usize) -> Vec3 {
    let state = &self.sides[side];
    state
      .post
      .as_ref()
      .and_then(|post| self.world.post_position(post))
      .unwrap_or(state.start)
  }

  /// How close to its post side `side` must be to hold it, in metres.
  #[must_use]
  pub fn post_radius(&self, side: usize) -> f64 {
    self.sides[side].post_radius
  }

  /// Whether each side had a ship within its post's radius of the post,
  /// as of the last round it had one in play.
  #[must_use]
  pub fn at_post(&self) -> [bool; 2] {
    [0, 1].map(|side| self.sides[side].at_post)
  }

  /// Hull left, as a share of the start, for each side: the true figure.
  #[must_use]
  pub fn hull_shares(&self) -> [f32; 2] {
    [0, 1].map(|side| {
      let side = &self.sides[side];
      side.hull_last as f32 / side.hull_at_start.max(1) as f32
    })
  }

  /// Encode one side's whole view as tokens into `buffers`, and remember
  /// which ship is which token for the choices that come back.
  pub fn observe_side(&mut self, side: usize, buffers: &mut crate::side::Buffers) {
    remember(&mut self.sides[side].memory, &self.views[side], self.rounds);
    self.sides[side].history.look(&self.views[side]);
    let shares = self.hull_shares();
    let state = &self.sides[side];
    let ctx = crate::side::SideContext {
      view: &self.views[side],
      memory: &state.memory,
      history: &state.history,
      round: self.rounds,
      max_rounds: self.max_rounds,
      own_hull_share: shares[side],
      enemy_hull_share: believed_hull(&state.memory),
      goal: state.goal,
      post: (state.goal == Goal::Hold).then(|| (self.post_of(side), state.post_radius)),
    };
    self.tokens[side] = crate::side::encode_side(&ctx, buffers);
  }

  /// Play a round with whole-side choices: for each network side, one choice
  /// per own-ship token, in token order. Baselines play their sides; `None`
  /// for a network side gives it no orders.
  pub fn step_sides(&mut self, choices: [Option<&[Choice]>; 2]) -> Step {
    let mut orders: Vec<(String, Intent)> = Vec::new();
    for side in 0..2 {
      let post = (self.sides[side].goal == Goal::Hold).then(|| (self.post_of(side), self.sides[side].post_radius));
      let view = &self.views[side];
      let intents = if let Some(commander) = self.sides[side].commander.as_mut() {
        futures::executor::block_on(commander.decide(view))
      } else if let Some(choices) = choices[side] {
        let picture = self.tokens[side].picture();
        let own: Vec<_> = self.tokens[side]
          .own
          .iter()
          .zip(choices)
          .filter_map(|(name, choice)| {
            view
              .own
              .iter()
              .find(|ship| ship.get_name() == name)
              .map(|ship| (ship, choice, &picture))
          })
          .collect();
        let mut intents = side_intents(&own, view);
        crate::side::hold_at_post(&mut intents, post);
        crate::orders::jump_when_clear(&mut intents, self.sides[side].drawn_goal, view);
        intents
      } else {
        vec![]
      };
      let ours = &view.own;
      let intents: Vec<(String, Intent)> = intents
        .into_iter()
        .filter(|(ship, _)| ours.iter().any(|own| own.get_name() == ship))
        .collect();
      self.sides[side].history.record(&intents);
      orders.extend(intents);
    }
    self.play(&orders)
  }

  /// Whether a side is played by the network (no baseline standing in).
  #[must_use]
  pub fn network_side(&self, side: usize) -> bool {
    self.sides[side].commander.is_none()
  }

  /// Write every slot's observation into `obs` (slots × [`OBS_LEN`]) and mask
  /// into `masks` (slots × [`MASK_LEN`]), and remember what each side has seen.
  ///
  /// # Panics
  /// Panics if the buffers are not the slots' size.
  pub fn observe_into(&mut self, obs: &mut [f32], masks: &mut [bool]) {
    assert_eq!(obs.len(), self.slots.len() * OBS_LEN);
    assert_eq!(masks.len(), self.slots.len() * MASK_LEN);
    for side in 0..2 {
      remember(&mut self.sides[side].memory, &self.views[side], self.rounds);
      self.sides[side].history.look(&self.views[side]);
    }
    let shares = self.hull_shares();
    for (slot, (out, mask)) in self
      .slots
      .iter_mut()
      .zip(obs.chunks_mut(OBS_LEN).zip(masks.chunks_mut(MASK_LEN)))
    {
      let view = &self.views[slot.side];
      let Some(me) = view.own.iter().find(|ship| ship.get_name() == slot.ship) else {
        encode_absent(out, mask);
        slot.picture = Picture::default();
        continue;
      };
      let memory = &self.sides[slot.side].memory;
      let ctx = Context {
        view,
        memory,
        round: self.rounds,
        max_rounds: self.max_rounds,
        own_hull_share: shares[slot.side],
        enemy_hull_share: believed_hull(memory),
        goal: self.sides[slot.side].goal,
        history: &self.sides[slot.side].history,
      };
      slot.picture = encode_ship(&ctx, me, out, mask);
    }
  }

  /// Play a round: the slots' `choices` (one per slot, in slot order) and the
  /// baselines' orders, all given against the last observation, then resolve.
  ///
  /// # Panics
  /// Panics if `choices` is not one per slot.
  pub fn step(&mut self, choices: &[Choice]) -> Step {
    assert_eq!(choices.len(), self.slots.len());
    let mut orders: Vec<(String, Intent)> = Vec::new();
    for side in 0..2 {
      let post = (self.sides[side].goal == Goal::Hold).then(|| (self.post_of(side), self.sides[side].post_radius));
      let view = &self.views[side];
      let intents = if let Some(commander) = self.sides[side].commander.as_mut() {
        futures::executor::block_on(commander.decide(view))
      } else {
        let own: Vec<_> = self
          .slots
          .iter()
          .zip(choices)
          .filter(|(slot, _)| slot.side == side)
          .filter_map(|(slot, choice)| {
            view
              .own
              .iter()
              .find(|ship| ship.get_name() == slot.ship)
              .map(|ship| (ship, choice, &slot.picture))
          })
          .collect();
        let mut intents = side_intents(&own, view);
        crate::side::hold_at_post(&mut intents, post);
        crate::orders::jump_when_clear(&mut intents, self.sides[side].drawn_goal, view);
        intents
      };
      let ours = &view.own;
      let intents: Vec<(String, Intent)> = intents
        .into_iter()
        .filter(|(ship, _)| ours.iter().any(|own| own.get_name() == ship))
        .collect();
      self.sides[side].history.record(&intents);
      orders.extend(intents);
    }
    self.play(&orders)
  }

  /// Give these orders and resolve the round.
  fn play(&mut self, orders: &[(String, Intent)]) -> Step {
    for (ship, intent) in orders {
      for request in tactics::orders(&self.world, ship, intent).unwrap_or_default() {
        apply(&self.server, request);
      }
    }
    let jumping: Vec<&str> = orders
      .iter()
      .filter(|(_, intent)| intent.engineering.iter().any(|verb| matches!(verb, EngineerVerb::Jump)))
      .map(|(ship, _)| ship.as_str())
      .collect();
    let before = std::mem::take(&mut self.world);
    // The game shares its server with nobody, so only a panic in an earlier
    // round could stop this one.
    #[allow(clippy::expect_used)]
    let effects = self.server.update().expect("the round can be played");
    let crashed = effects
      .iter()
      .filter(|effect| matches!(effect, EffectMsg::Message { content, .. } if content.contains("crashed into")))
      .count();
    self.crashes += u32::try_from(crashed).unwrap_or(u32::MAX);
    self.rounds += 1;
    self.world = entities(&self.server);
    for ship in jumping {
      if !self.world.ships.contains_key(ship) {
        let hull = before.ships.get(ship).map_or(0, |ship| ship.current_hull);
        self.departed.insert(ship.to_string(), hull);
        if self.shaping.firepower != 0.0 {
          let side = usize::from(self.sides[1].ships.iter().any(|name| name == ship));
          let firepower = before
            .ships
            .get(ship)
            .map_or(0.0, |left| firepower(left, &self.sides[side].foes_at_start));
          self.departed_firepower.insert(ship.to_string(), firepower);
        }
      }
    }
    self.views = [0, 1].map(|side| observe(&self.world, &present(&self.world, &self.sides[side].ships)));
    self.score()
  }

  fn score(&mut self) -> Step {
    let hulls = [0, 1].map(|side| {
      let ships = &self.sides[side].ships;
      hull_of(&self.world, ships) + ships.iter().filter_map(|ship| self.departed.get(ship)).sum::<u32>()
    });
    let lost = [0, 1].map(|side| {
      let side_state = &self.sides[side];
      side_state.hull_last.saturating_sub(hulls[side]) as f32 / side_state.hull_at_start.max(1) as f32
    });
    let mut rewards = [0, 1].map(|side| SHAPING * (lost[1 - side] - lost[side]) - ROUND_COST);
    for (side, hull) in self.sides.iter_mut().zip(hulls) {
      side.hull_last = hull;
    }
    let posts = [0, 1].map(|side| self.post_of(side));
    for ((reward, state), post) in rewards.iter_mut().zip(self.sides.iter_mut()).zip(posts) {
      let mut in_play = state.ships.iter().filter_map(|ship| self.world.ships.get(ship)).peekable();
      if in_play.peek().is_none() {
        continue;
      }
      let radius = state.post_radius;
      state.at_post = in_play.any(|ship| (ship.get_position() - post).magnitude() <= radius);
      if state.goal == Goal::Hold && state.at_post {
        state.held_rounds += 1;
        *reward += self.shaping.hold;
      }
    }
    if self.shaping.kills != 0.0 {
      let still = [0, 1].map(|side| {
        let ships = &self.sides[side].ships;
        ships
          .iter()
          .filter(|ship| {
            self.world.ships.contains_key(*ship) || self.departed.contains_key(*ship) || aboard(&self.world, ship)
          })
          .count()
      });
      let killed = [0, 1].map(|side| {
        let state = &self.sides[side];
        state.ships_last.saturating_sub(still[side]) as f32 / state.ships.len().max(1) as f32
      });
      for side in 0..2 {
        rewards[side] += self.shaping.kills * (killed[1 - side] - killed[side]);
        self.sides[side].ships_last = still[side];
      }
    }
    if self.shaping.firepower != 0.0 {
      let now = [0, 1].map(|side| self.side_firepower(side));
      // Signed: guns powered down and brought back net to nothing.
      let lost = [0, 1].map(|side| {
        let state = &self.sides[side];
        if state.firepower_at_start > 0.0 {
          (state.firepower_last - now[side]) / state.firepower_at_start
        } else {
          0.0
        }
      });
      for side in 0..2 {
        rewards[side] += self.shaping.firepower * (lost[1 - side] - lost[side]);
        self.sides[side].firepower_last = now[side];
      }
    }

    let end = self.end();
    if let Some(end) = end {
      for (side, reward) in rewards.iter_mut().enumerate() {
        let ending = match end {
          End::Destroyed { side: loser } if loser == side => Ending::WeDestroyed,
          End::Destroyed { .. } => Ending::EnemyDestroyed,
          End::Fled { side: runner } if runner == side => Ending::WeFled,
          End::Fled { .. } => Ending::EnemyFled,
          End::Draw => Ending::Draw,
        };
        *reward += terminal(self.sides[side].goal, ending, &self.tally(side));
      }
    }
    Step { rewards, end }
  }

  /// What a side has done so far, for its goal's score.
  #[must_use]
  pub fn tally(&self, side: usize) -> Tally {
    let enemy = &self.sides[1 - side];
    let ours = &self.sides[side];
    // Got away: jumped out safely, by the server's own record. A misjump
    // leaves too, but is no escape.
    let safe = |ships: &[String]| {
      ships
        .iter()
        .filter(|ship| self.world.departed.iter().any(|d| d.safe && &d.name == *ship))
        .count()
    };
    let needed = self.scenario.entities.metadata.escape_needed;
    let escape = |ships: &[String]| {
      let got = safe(ships);
      let alive = got + present(&self.world, ships).len();
      let need = escape_needed(ships.len(), needed);
      Escape {
        share: got as f32 / ships.len().max(1) as f32,
        made: got >= need,
        alive: alive >= need,
      }
    };
    Tally {
      dealt: 1.0 - enemy.hull_last as f32 / enemy.hull_at_start.max(1) as f32,
      escape: escape(&ours.ships),
      holding: ours.at_post,
      held: ours.held_rounds as f32 / self.max_rounds.max(1) as f32,
      kept: ours.hull_last as f32 / ours.hull_at_start.max(1) as f32,
      enemy_escaping: enemy.goal == Goal::Escape,
      enemy_escape: escape(&enemy.ships),
    }
  }

  /// Whether the game is over, and how.
  fn end(&mut self) -> Option<End> {
    let in_play = [0, 1].map(|side| present(&self.world, &self.sides[side].ships));
    let gone = in_play.each_ref().map(Vec::is_empty);
    if gone[0] || gone[1] {
      if gone[0] && gone[1] {
        return Some(End::Draw);
      }
      let side = usize::from(gone[1]);
      let jumped = self.sides[side].ships.iter().any(|ship| self.departed.contains_key(ship));
      return Some(if jumped {
        End::Fled { side }
      } else {
        End::Destroyed { side }
      });
    }

    // Who has run, by the rule the harness ends games by.
    let fled = self.retreats.update(&self.world, &self.rosters);
    let ran = [0, 1].map(|side| fled.contains(&self.sides[side].name));
    match ran {
      [true, true] => return Some(End::Draw),
      [true, false] => return Some(End::Fled { side: 0 }),
      [false, true] => return Some(End::Fled { side: 1 }),
      [false, false] => {}
    }
    (self.rounds >= self.max_rounds).then_some(End::Draw)
  }

  /// Play a round with the slots' orders given directly, as intents: for
  /// checking that a commander's orders mean the same through the action
  /// space as given straight.
  pub fn step_intents(&mut self, slot_orders: &[(String, Intent)]) -> Step {
    let mut orders: Vec<(String, Intent)> = slot_orders.to_vec();
    for side in 0..2 {
      if let Some(commander) = self.sides[side].commander.as_mut() {
        orders.extend(futures::executor::block_on(commander.decide(&self.views[side])));
      }
    }
    for side in &mut self.sides {
      let theirs: Vec<(String, Intent)> =
        orders.iter().filter(|(ship, _)| side.ships.contains(ship)).cloned().collect();
      side.history.record(&theirs);
    }
    self.play(&orders)
  }
}

/// A game's slots and their sides, by side name: for reporting.
#[must_use]
pub fn roster(game: &Game) -> BTreeMap<String, Vec<String>> {
  let mut roster = BTreeMap::<String, Vec<String>>::new();
  for slot in game.slots() {
    roster
      .entry(game.side_name(slot.side).to_string())
      .or_default()
      .push(slot.ship.clone());
  }
  roster
}
