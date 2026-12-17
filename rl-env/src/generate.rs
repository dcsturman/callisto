//! Scenarios drawn at random for training, so the network meets capital
//! ships, spinal mounts, batteries and carriers in many more fights than the
//! shipped scenario files give, and never the same one twice.
//!
//! A generated scenario is named in a pool as `gen:<kind>` beside the
//! scenario files, and each game draws its own fleets from the seed: two
//! sides, Blue and Red, each one or two capital ships from the Keelhaven
//! designs with a screen of escorts, and in a carrier fight a carrier with her
//! craft aboard (`aboard`, as a scenario file would have them). The fleets
//! open beyond Distant of each other with the attackers under way, so the
//! first shots come after a few rounds, as at Keelhaven; now and then Red
//! holds the point it starts at, as Keelhaven's defenders hold the moon.

use std::collections::HashMap;
use std::sync::Arc;

use callisto::crew::{Crew, Engineer, Skills};
use callisto::entity::{Entities, Entity, Vec3};
use callisto::ship::{CounterMeasures, Goal, Gun, Magazine, Post, ShipDesignTemplate, Team, WeaponMount, WeaponType};
use callisto::software::{Software, SoftwareKind};
use rand::rngs::SmallRng;
use rand::{Rng, SeedableRng};

/// The kinds of fight the generator draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
  /// Capital ships and escorts, no craft aboard: spinals and batteries.
  Capital,
  /// A carrier with her craft aboard on each side, and escorts.
  Carrier,
  /// Either, drawn game by game: capitals with their craft aboard when the
  /// design has berths, most of the time.
  Fleet,
  /// Small ships, drawn from every armed design up to [`SKIRMISH_TONS`], the
  /// sides roughly matched by price, each ship's fittings varied (see
  /// [`vary`]), at any range from Medium to Distant. Drawn afresh for every
  /// game (see [`Kind::redrawn`]), so the network meets thousands of
  /// matchups and has to learn from what a ship is, not which ship it is.
  Skirmish,
}

impl Kind {
  /// The kind a pool entry names: `gen:capital`, `gen:carrier` or
  /// `gen:fleet`.
  #[must_use]
  pub fn parse(name: &str) -> Option<Kind> {
    match name.strip_prefix("gen:")? {
      "capital" => Some(Kind::Capital),
      "carrier" => Some(Kind::Carrier),
      "fleet" => Some(Kind::Fleet),
      "skirmish" => Some(Kind::Skirmish),
      _ => None,
    }
  }

  /// A pool entry `gen:<kind>:<seed>`: the kind and the seed it draws
  /// its fight from. A bare `gen:<kind>` is seed 0.
  #[must_use]
  pub fn parse_entry(entry: &str) -> Option<(Kind, u64)> {
    let rest = entry.strip_prefix("gen:")?;
    let (kind, seed) = rest.split_once(':').unwrap_or((rest, "0"));
    Some((Kind::parse(&format!("gen:{kind}"))?, seed.parse().ok()?))
  }

  /// The pool entry's name.
  #[must_use]
  pub fn name(self) -> &'static str {
    match self {
      Kind::Capital => "gen:capital",
      Kind::Carrier => "gen:carrier",
      Kind::Fleet => "gen:fleet",
      Kind::Skirmish => "gen:skirmish",
    }
  }

  /// Whether every game of this kind draws a new fight, from the game's own
  /// seed, rather than replaying the one its pool entry names.
  #[must_use]
  pub fn redrawn(self) -> bool {
    self == Kind::Skirmish
  }
}

/// The capital designs, as `docs/capital_ships_plan.md` step 7 built them.
pub const CAPITALS: [&str; 4] = [
  "Battle Rider - Hadrian",
  "Planetoid Monitor - Jaellemo",
  "Strike Carrier - Wind",
  "Light Cruiser - Valiant",
];
/// The carriers among them, the craft they carry and how many berths they
/// have for them.
pub const CARRIERS: [(&str, &str, u32); 2] = [
  ("Strike Carrier - Wind", "Mantis Fighter", 80),
  ("Planetoid Monitor - Jaellemo", "Heavy Fighter", 30),
];
/// The escorts a side's screen is drawn from.
pub const ESCORTS: [&str; 8] = [
  "Fleet Escort - P.F. Sloan",
  "Midu Agasham",
  "Destroyer Escort - Fer-de-Lance",
  "Destroyer Escort - Chrysanthemum",
  "Colonial Cruiser - Kinunir",
  "System Defence Boat - Dragon",
  "Gazelle",
  "Patrol Corvette - Type T",
];
/// The fewest craft a carrier sails with.
pub const LEAST_CRAFT: u32 = 6;
/// The most ships a side may have in a training game, craft aboard
/// included: the network's own-ship slots.
pub const MAX_SIDE: usize = ai_ships::network::encode::MAX_SHIPS;
/// How far apart the fleets open, in metres: beyond Distant, as at Keelhaven.
pub const APART: (f64, f64) = (6.0e7, 1.2e8);
/// The attackers' closing speed, metres a second.
pub const CLOSING: (f64, f64) = (5_000.0, 20_000.0);
/// How far a ship may sit from her fleet's middle, in metres.
pub const SPREAD: f64 = 2.0e6;
/// The share of games in which Red holds where it starts.
pub const HOLD_SHARE: f64 = 0.3;

/// A trained crew for `design`: skill 2 throughout, pilots 3 on craft,
/// a spare gunner for every launcher and sandcaster mount (so reloading is
/// free, as the capital designs have it), a second engineer and a sensor
/// operator on anything over 1,000 tons, leadership on a capital.
#[must_use]
pub fn trained_crew(design: &ShipDesignTemplate) -> Crew {
  crew_at(design, 2)
}

/// A crew for `design` at `skill` throughout, laid out as [`trained_crew`]
/// lays it out: pilots one better on craft, the spare gunners, the second
/// engineer and sensor operator over 1,000 tons, leadership on a capital.
#[must_use]
pub fn crew_at(design: &ShipDesignTemplate, skill: u8) -> Crew {
  let mut crew = Crew::new();
  let craft = design.displacement <= 100;
  crew.set_skill(Skills::Pilot, if craft { skill + 1 } else { skill });
  crew.add_sensor_operator(skill);
  if design.displacement > 1_000 {
    crew.add_sensor_operator(skill);
  }
  let engineer = Engineer {
    jump: skill,
    power: skill,
    maneuver: skill,
    mechanic: skill,
    remote_ops: skill,
    ..Engineer::default()
  };
  crew.add_engineer(engineer.clone());
  if design.displacement > 1_000 {
    crew.add_engineer(engineer);
  }
  let reloads = design
    .weapons
    .iter()
    .filter(|weapon| {
      weapon
        .kinds()
        .iter()
        .any(|kind| matches!(kind, WeaponType::Missile | WeaponType::Torpedo | WeaponType::Sand))
    })
    .count();
  for _ in 0..design.weapons.len() + reloads {
    crew.add_gunnery(skill);
  }
  if design.displacement >= 10_000 {
    crew.set_skill(Skills::Leadership, skill);
  }
  crew
}

struct Fleet {
  team: Team,
  centre: Vec3,
  velocity: Vec3,
  hold: bool,
}

/// One side's ships: each design by name with the squadron it flies in, and
/// the craft aboard the carriers.
struct Draw {
  /// `(design, squadron)` for every ship on the plot.
  ships: Vec<(&'static str, String)>,
  /// `(carrier index in `ships`, craft design, how many)`.
  aboard: Vec<(usize, &'static str, u32)>,
}

fn draw(kind: Kind, rng: &mut SmallRng, team: Team) -> Draw {
  let mut ships: Vec<(&'static str, String)> = Vec::new();
  let mut aboard = Vec::new();
  let line = format!("{team:?} Line");
  let capitals = rng.gen_range(1..=2);
  for n in 0..capitals {
    let carrier = match kind {
      Kind::Carrier => n == 0,
      Kind::Fleet => rng.gen_bool(0.7),
      Kind::Capital | Kind::Skirmish => false,
    };
    let design = if carrier {
      CARRIERS[rng.gen_range(0..CARRIERS.len())].0
    } else {
      CAPITALS[rng.gen_range(0..CAPITALS.len())]
    };
    if let Some((_, craft, _)) = CARRIERS.iter().find(|(name, _, _)| *name == design && carrier) {
      aboard.push((ships.len(), *craft, 0));
    }
    ships.push((design, line.clone()));
  }
  let screen = format!("{team:?} Screen");
  let escorts = rng.gen_range(2..=if aboard.is_empty() { 6 } else { 4 });
  for _ in 0..escorts {
    ships.push((ESCORTS[rng.gen_range(0..ESCORTS.len())], screen.clone()));
  }
  // A training game has at most MAX_SIDE ships a side, the network's slots,
  // and the craft aboard are the side's ships too: the air groups share what
  // the ships on the plot leave, at least LEAST_CRAFT a carrier.
  let room = (MAX_SIDE - ships.len()) as u32;
  let carriers = aboard.len() as u32;
  for (_, _, count) in &mut aboard {
    let most = (room / carriers.max(1)).max(LEAST_CRAFT);
    *count = rng.gen_range(LEAST_CRAFT..=most);
  }
  Draw { ships, aboard }
}

fn place(rng: &mut SmallRng, fleet: &Fleet) -> Vec3 {
  let offset = Vec3::new(
    rng.gen_range(-SPREAD..=SPREAD),
    rng.gen_range(-SPREAD..=SPREAD),
    rng.gen_range(-SPREAD / 4.0..=SPREAD / 4.0),
  );
  fleet.centre + offset
}

/// The largest ship a skirmish draws, in tons: capitals are the other
/// kinds' business.
pub const SKIRMISH_TONS: u32 = 5_000;
/// The smallest: craft fly from carriers, in the carrier fights.
pub const SKIRMISH_LEAST_TONS: u32 = 100;
/// The most ships a skirmish side fields.
pub const SKIRMISH_SIDE: usize = 10;
/// How far apart a skirmish opens, in metres: from inside Medium to past
/// Very Long, drawn evenly on a log scale so close fights are as common as
/// long ones.
pub const SKIRMISH_APART: (f64, f64) = (3.0e6, 6.5e7);
/// How far a skirmisher may sit from her side's middle, in metres.
pub const SKIRMISH_SPREAD: f64 = 5.0e5;

/// The designs a skirmish draws from: armed, and between
/// [`SKIRMISH_LEAST_TONS`] and [`SKIRMISH_TONS`], in name order so a seed
/// always draws the same fight.
fn skirmishers<S: std::hash::BuildHasher>(
  designs: &HashMap<String, Arc<ShipDesignTemplate>, S>,
) -> Vec<Arc<ShipDesignTemplate>> {
  let mut eligible: Vec<Arc<ShipDesignTemplate>> = designs
    .values()
    .filter(|design| {
      (SKIRMISH_LEAST_TONS..=SKIRMISH_TONS).contains(&design.displacement)
        && design.weapons.iter().any(|weapon| {
          weapon
            .kinds()
            .iter()
            .any(|kind| !matches!(kind, WeaponType::Sand | WeaponType::PointDefense))
        })
    })
    .cloned()
    .collect();
  eligible.sort_by(|a, b| a.name.cmp(&b.name));
  eligible
}

/// What a design costs, for matching sides: its price where the data sheet
/// gives one, otherwise a quarter of a megacredit a ton.
fn price(design: &ShipDesignTemplate) -> f64 {
  design.cost_mcr.unwrap_or_else(|| f64::from(design.displacement) * 0.25)
}

/// One skirmish side: a squadron of one design, or a mix of up to three.
/// `budget` is what the other side cost, or `None` for the first side,
/// which draws one to six ships; the second buys ships until it has spent
/// about that, give or take, so the sides are near enough even but not
/// always.
fn skirmish_side(
  rng: &mut SmallRng, pool: &[Arc<ShipDesignTemplate>], budget: Option<f64>,
) -> Vec<Arc<ShipDesignTemplate>> {
  let kinds = if rng.gen_bool(0.5) { 1 } else { rng.gen_range(2..=3) };
  let picks: Vec<Arc<ShipDesignTemplate>> =
    (0..kinds).map(|_| Arc::clone(&pool[rng.gen_range(0..pool.len())])).collect();
  let mut side = Vec::new();
  match budget {
    None => {
      for n in 0..rng.gen_range(1..=6) {
        side.push(Arc::clone(&picks[n % picks.len()]));
      }
    }
    Some(budget) => {
      let target = budget * rng.gen_range(-0.35_f64..=0.35).exp();
      let mut spent = 0.0;
      while side.is_empty() || (spent < target && side.len() < SKIRMISH_SIDE) {
        let design = &picks[side.len() % picks.len()];
        spent += price(design);
        side.push(Arc::clone(design));
      }
    }
  }
  side
}

/// One ship's design, refitted at random: so the network sees each design
/// with and without countermeasures, with more armour or less, at a higher
/// or lower TL, with and without Evade, and with its turrets carrying other
/// guns. Each change is drawn on its own; most ships keep most of their
/// fittings. A turret given missiles or sand takes the usual load for them.
#[must_use]
pub fn vary(design: &ShipDesignTemplate, rng: &mut SmallRng) -> ShipDesignTemplate {
  let mut varied = design.clone();
  if rng.gen_bool(0.3) {
    varied.countermeasures =
      [None, Some(CounterMeasures::Standard), Some(CounterMeasures::Military)][rng.gen_range(0..3)];
  }
  if rng.gen_bool(0.3) {
    varied.armor = varied.armor.saturating_add_signed(rng.gen_range(-2..=2));
  }
  if rng.gen_bool(0.25) {
    varied.tl = varied.tl.saturating_add_signed(rng.gen_range(-2..=2)).clamp(7, 15);
  }
  if rng.gen_bool(0.25) {
    varied.software.retain(|software| software.kind != SoftwareKind::Evade);
    let level = rng.gen_range(0..=2);
    if level > 0 {
      varied.software.push(Software::new(SoftwareKind::Evade, level));
    }
  }
  let mut rearmed = false;
  for weapon in &mut varied.weapons {
    if weapon.mount == WeaponMount::Turret && rng.gen_bool(0.15) {
      const TURRET_GUNS: [WeaponType; 4] = [
        WeaponType::Pulse,
        WeaponType::Beam,
        WeaponType::Missile,
        WeaponType::Sand,
      ];
      for gun in &mut weapon.guns {
        *gun = Gun::new(TURRET_GUNS[rng.gen_range(0..TURRET_GUNS.len())]);
      }
      rearmed = true;
    }
  }
  if rearmed {
    // The stated stock was for the old guns: take the usual load instead.
    varied.magazine = Magazine::default();
  }
  varied
}

/// A skirmish for `seed`: see [`Kind::Skirmish`].
fn skirmish<S: std::hash::BuildHasher>(
  seed: u64, designs: &HashMap<String, Arc<ShipDesignTemplate>, S>, world: &mut Entities,
) {
  let mut rng = SmallRng::seed_from_u64(seed ^ 0x5348_4950_5341_4D50);
  let pool = skirmishers(designs);
  assert!(!pool.is_empty(), "no designs a skirmish can draw");
  let blue = skirmish_side(&mut rng, &pool, None);
  let red = skirmish_side(&mut rng, &pool, Some(blue.iter().map(|design| price(design)).sum()));
  let apart = rng.gen_range(SKIRMISH_APART.0.ln()..=SKIRMISH_APART.1.ln()).exp();
  let closing = rng.gen_range(0.0..=5_000.0);
  let hold = rng.gen_bool(HOLD_SHARE);
  let fleets = [
    (Team::Blue, Vec3::new(0.0, 0.0, 0.0), Vec3::new(closing, 0.0, 0.0), false, blue),
    (Team::Red, Vec3::new(apart, 0.0, 0.0), Vec3::new(0.0, 0.0, 0.0), hold, red),
  ];
  for (team, centre, velocity, hold, ships) in fleets {
    for (n, base) in ships.iter().enumerate() {
      let design = Arc::new(vary(base, &mut rng));
      let skill = rng.gen_range(1..=3);
      let name = format!("{team:?} {}", n + 1);
      let at = centre
        + Vec3::new(
          rng.gen_range(-SKIRMISH_SPREAD..=SKIRMISH_SPREAD),
          rng.gen_range(-SKIRMISH_SPREAD..=SKIRMISH_SPREAD),
          rng.gen_range(-SKIRMISH_SPREAD / 4.0..=SKIRMISH_SPREAD / 4.0),
        );
      world.add_ship(name.clone(), at, velocity, &design, Some(crew_at(&design, skill)), None);
      let mut ship = world.ships[&name].write().unwrap();
      ship.team = Some(team);
      ship.squadron = Some(format!("{team:?} Squadron"));
      if hold {
        ship.goal = Some(Goal::Hold);
        ship.post = Some(Post::At([centre.x, centre.y, centre.z]));
      }
    }
  }
}

/// A scenario of `kind` for `seed`, from `designs`.
///
/// # Panics
/// Panics if a design the generator needs is not in `designs`, or a craft
/// cannot be put aboard her carrier.
#[must_use]
pub fn generate<S: std::hash::BuildHasher>(
  kind: Kind, seed: u64, designs: &HashMap<String, Arc<ShipDesignTemplate>, S>,
) -> Entities {
  let mut world = Entities::default();
  world.metadata.name = format!("{} #{seed}", kind.name());
  if kind == Kind::Skirmish {
    skirmish(seed, designs, &mut world);
    return world;
  }
  let mut rng = SmallRng::seed_from_u64(seed ^ 0x6745_2301_CAFE_F00D);
  let apart = rng.gen_range(APART.0..=APART.1);
  let closing = rng.gen_range(CLOSING.0..=CLOSING.1);
  let hold = rng.gen_bool(HOLD_SHARE);
  let fleets = [
    Fleet {
      team: Team::Blue,
      centre: Vec3::new(0.0, 0.0, 0.0),
      velocity: Vec3::new(closing, 0.0, 0.0),
      hold: false,
    },
    Fleet {
      team: Team::Red,
      centre: Vec3::new(apart, 0.0, 0.0),
      velocity: Vec3::new(0.0, 0.0, 0.0),
      hold,
    },
  ];
  let design = |name: &str| {
    designs
      .get(name)
      .cloned()
      .unwrap_or_else(|| panic!("the generator needs the design {name}"))
  };
  for fleet in &fleets {
    let drawn = draw(kind, &mut rng, fleet.team);
    let mut names = Vec::new();
    for (n, (design_name, squadron)) in drawn.ships.iter().enumerate() {
      let template = design(design_name);
      let name = format!(
        "{:?} {} {}",
        fleet.team,
        if n < 2 && CAPITALS.contains(design_name) {
          "Capital"
        } else {
          "Escort"
        },
        n + 1
      );
      let at = place(&mut rng, fleet);
      world.add_ship(name.clone(), at, fleet.velocity, &template, Some(trained_crew(&template)), None);
      let mut ship = world.ships[&name].write().unwrap();
      ship.team = Some(fleet.team);
      ship.squadron = Some(squadron.clone());
      if fleet.hold {
        ship.goal = Some(Goal::Hold);
        ship.post = Some(Post::At([fleet.centre.x, fleet.centre.y, fleet.centre.z]));
      }
      drop(ship);
      names.push(name);
    }
    for (carrier, craft_design, count) in &drawn.aboard {
      let template = design(craft_design);
      let carrier_name = &names[*carrier];
      for k in 0..*count {
        let name = format!("{carrier_name} Wing {}-{:02}", k / 20 + 1, k % 20 + 1);
        let at = world.ships[carrier_name].read().unwrap().get_position();
        world.add_ship(name.clone(), at, fleet.velocity, &template, Some(trained_crew(&template)), None);
        {
          let mut craft = world.ships[&name].write().unwrap();
          craft.team = Some(fleet.team);
          craft.squadron = Some(format!("{carrier_name} Wing {}", k / 20 + 1));
          if fleet.hold {
            craft.goal = Some(Goal::Hold);
            craft.post = Some(Post::At([fleet.centre.x, fleet.centre.y, fleet.centre.z]));
          }
        }
        world
          .embark_ship(&name, carrier_name)
          .unwrap_or_else(|e| panic!("{name} aboard {carrier_name}: {e}"));
      }
    }
  }
  world
}

#[cfg(test)]
mod tests {
  use super::*;
  use cgmath::InnerSpace;

  fn designs() -> Arc<HashMap<String, Arc<ShipDesignTemplate>>> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
      callisto::ship::replace_ship_templates(
        callisto::ship::load_ship_templates_from_dir("../callisto/ship_templates")
          .await
          .unwrap(),
      );
    });
    callisto::ship::get_ship_templates_snapshot()
  }

  #[test]
  fn entries_parse() {
    assert_eq!(Kind::parse_entry("gen:carrier:7"), Some((Kind::Carrier, 7)));
    assert_eq!(Kind::parse_entry("gen:capital"), Some((Kind::Capital, 0)));
    assert_eq!(Kind::parse_entry("gen:carrier:x"), None);
    assert_eq!(Kind::parse_entry("Thebus.json"), None);
  }

  #[test]
  fn names_parse() {
    assert_eq!(Kind::parse("gen:carrier"), Some(Kind::Carrier));
    assert_eq!(Kind::parse("gen:fleet"), Some(Kind::Fleet));
    assert_eq!(Kind::parse("gen:capital"), Some(Kind::Capital));
    assert_eq!(Kind::parse("gen:x"), None);
    assert_eq!(Kind::parse("../callisto/scenarios/Thebus.json"), None);
  }

  /// A carrier fight has a carrier a side with her craft aboard, at least
  /// ten and within her berths, the sides open beyond Distant, and the same
  /// seed draws the same fight.
  #[test]
  fn a_carrier_fight_has_craft_aboard_and_opens_at_distant() {
    let designs = designs();
    for seed in 0..6 {
      let world = generate(Kind::Carrier, seed, &designs);
      let sides = ai_ships::harness::sides(&world);
      assert_eq!(sides.len(), 2, "{seed}");
      for team in ["Blue", "Red"] {
        let on_plot: Vec<_> = world
          .ships
          .values()
          .map(|ship| ship.read().unwrap())
          .filter(|ship| format!("{:?}", ship.team.unwrap()) == team)
          .collect();
        assert!(on_plot.len() >= 3, "{seed}: {} on the plot", on_plot.len());
        assert!(sides[team].len() <= MAX_SIDE, "{seed}: {} ships on {team}", sides[team].len());
        let carriers: Vec<_> = on_plot.iter().filter(|ship| !ship.embarked.is_empty()).collect();
        assert!(!carriers.is_empty(), "{seed}: no carrier on {team}");
        for carrier in carriers {
          let aboard = carrier.embarked.len();
          assert!(
            aboard >= LEAST_CRAFT as usize && aboard <= carrier.berths().len(),
            "{seed}: {aboard}"
          );
          assert!(carrier.embarked.iter().all(|craft| craft.team == carrier.team));
          assert!(carrier.launch_per_round(carrier.embarked[0].design.displacement) > 0, "a tube");
        }
        assert!(sides[team].len() > on_plot.len(), "the craft aboard are the side's ships too");
        assert!(on_plot.iter().all(|ship| ship.get_crew().get_pilot() >= 2), "a trained crew");
      }
      let blue: Vec<Vec3> = world
        .ships
        .values()
        .map(|ship| ship.read().unwrap())
        .filter(|ship| ship.team == Some(Team::Blue))
        .map(|ship| ship.get_position())
        .collect();
      let red: Vec<Vec3> = world
        .ships
        .values()
        .map(|ship| ship.read().unwrap())
        .filter(|ship| ship.team == Some(Team::Red))
        .map(|ship| ship.get_position())
        .collect();
      let nearest = blue
        .iter()
        .flat_map(|a| red.iter().map(move |b| (a - b).magnitude()))
        .fold(f64::INFINITY, f64::min);
      assert!(nearest > 5.0e7, "{seed}: {nearest} m apart");
    }
    let again = generate(Kind::Carrier, 3, &designs);
    let once = generate(Kind::Carrier, 3, &designs);
    assert_eq!(
      ai_ships::harness::sides(&again),
      ai_ships::harness::sides(&once),
      "the same seed, the same fleets"
    );
  }

  /// A skirmish: two sides of small armed ships within the limits, opening
  /// anywhere from Medium to past Very Long; the same seed draws the same
  /// fight, and over many seeds the draws cover many designs, matchups and
  /// ranges.
  #[test]
  fn a_skirmish_is_small_armed_ships_drawn_widely() {
    let designs = designs();
    let mut seen = std::collections::HashSet::new();
    let mut closest = f64::INFINITY;
    let mut furthest: f64 = 0.0;
    for seed in 0..200 {
      let world = generate(Kind::Skirmish, seed, &designs);
      let sides = ai_ships::harness::sides(&world);
      assert_eq!(sides.len(), 2, "{seed}");
      for ships in sides.values() {
        assert!((1..=SKIRMISH_SIDE).contains(&ships.len()), "{seed}: {} ships", ships.len());
      }
      for ship in world.ships.values() {
        let ship = ship.read().unwrap();
        assert!(
          (SKIRMISH_LEAST_TONS..=SKIRMISH_TONS).contains(&ship.design.displacement),
          "{seed}: {} at {} tons",
          ship.design.name,
          ship.design.displacement
        );
        assert!(!ship.design.weapons.is_empty(), "{seed}: {} is unarmed", ship.design.name);
        seen.insert(ship.design.name.clone());
      }
      let at = |team| -> Vec<Vec3> {
        world
          .ships
          .values()
          .map(|ship| ship.read().unwrap())
          .filter(|ship| ship.team == Some(team))
          .map(|ship| ship.get_position())
          .collect()
      };
      let (blue, red) = (at(Team::Blue), at(Team::Red));
      let middle =
        |ships: &[Vec3]| ships.iter().fold(Vec3::new(0.0, 0.0, 0.0), |sum, at| sum + at) / ships.len() as f64;
      let apart = (middle(&blue) - middle(&red)).magnitude();
      closest = closest.min(apart);
      furthest = furthest.max(apart);
    }
    assert!(seen.len() >= 20, "only {} designs drawn", seen.len());
    assert!(closest < 1.0e7, "never opened inside Medium: {closest} m");
    assert!(furthest > 5.0e7, "never opened past Very Long: {furthest} m");
    let again = generate(Kind::Skirmish, 7, &designs);
    let once = generate(Kind::Skirmish, 7, &designs);
    assert_eq!(
      ai_ships::harness::sides(&again),
      ai_ships::harness::sides(&once),
      "the same seed, the same fight"
    );
  }

  /// Varying a design changes its fittings now and then and keeps it whole:
  /// over many draws some gain countermeasures, some change armour, TL or
  /// Evade, and a turret given new guns takes the usual load.
  #[test]
  fn varied_designs_change_their_fittings() {
    let designs = designs();
    let base = &designs["Patrol Corvette - Type T"];
    let mut rng = SmallRng::seed_from_u64(1);
    let mut changed = [0; 5];
    for _ in 0..400 {
      let varied = vary(base, &mut rng);
      assert_eq!(varied.name, base.name);
      assert_eq!(varied.weapons.len(), base.weapons.len());
      assert!((7..=15).contains(&varied.tl));
      changed[0] += usize::from(varied.countermeasures != base.countermeasures);
      changed[1] += usize::from(varied.armor != base.armor);
      changed[2] += usize::from(varied.tl != base.tl);
      let evade = |design: &ShipDesignTemplate| {
        design
          .software
          .iter()
          .find(|software| software.kind == SoftwareKind::Evade)
          .map(|software| software.level)
      };
      changed[3] += usize::from(evade(&varied) != evade(base));
      let rearmed = varied
        .weapons
        .iter()
        .zip(&base.weapons)
        .any(|(new, old)| new.guns.iter().map(|gun| gun.kind).ne(old.guns.iter().map(|gun| gun.kind)));
      if rearmed {
        changed[4] += 1;
        assert!(varied.magazine.is_empty(), "the usual load for the new guns");
      }
    }
    assert!(changed.iter().all(|&count| count > 20), "{changed:?}");
    assert!(
      changed.iter().all(|&count| count < 250),
      "most ships keep their fittings: {changed:?}"
    );
  }

  /// A capital fight carries nothing aboard, and some seeds have Red hold
  /// its ground.
  #[test]
  fn a_capital_fight_has_capitals_and_sometimes_a_holder() {
    let designs = designs();
    let mut held = 0;
    for seed in 0..20 {
      let world = generate(Kind::Capital, seed, &designs);
      let ships: Vec<_> = world.ships.values().map(|ship| ship.read().unwrap()).collect();
      assert!(ships.iter().all(|ship| ship.embarked.is_empty()), "{seed}");
      assert!(
        ships
          .iter()
          .any(|ship| ship.team == Some(Team::Blue) && ship.design.displacement >= 30_000),
        "{seed}: Blue has a capital"
      );
      assert!(
        ships
          .iter()
          .any(|ship| ship.team == Some(Team::Red) && ship.design.displacement >= 30_000),
        "{seed}: Red has a capital"
      );
      let holders = ships.iter().filter(|ship| ship.goal == Some(Goal::Hold)).count();
      if holders > 0 {
        held += 1;
        assert!(ships
          .iter()
          .filter(|ship| ship.team == Some(Team::Red))
          .all(|ship| ship.goal == Some(Goal::Hold) && ship.post.is_some()));
      }
    }
    assert!(held > 0 && held < 20, "{held} of 20 held");
  }

  #[test]
  fn a_trained_crew_mans_every_mount_with_spares_for_the_launchers() {
    let designs = designs();
    let wind = &designs["Strike Carrier - Wind"];
    let crew = trained_crew(wind);
    assert!(crew.gunners() > wind.weapons.len(), "spares for the missile and sand batteries");
    assert_eq!(crew.get_pilot(), 2);
    assert_eq!(crew.sensor_operators(), 2);
    let fighter = &designs["Light Fighter"];
    assert_eq!(trained_crew(fighter).get_pilot(), 3);
  }
}
