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
//!
//! The rest are drawn afresh for every game rather than once a seed:
//! skirmishes of small ships and craft; fleet actions with capitals,
//! escorts, support ships and craft aboard; and three fighter fights --
//! dogfights, ships with fighters in support, and fighters against ships
//! (see [`Kind`]).
//!
//! Any of them can be fought beside a world: a pool entry whose kind is
//! marked `+world`, as `gen:skirmish+world`, has a planet or a moon put
//! near the fleets for each game, and now and then a moon going round it
//! (see [`add_worlds`]).

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(
  clippy::unwrap_used,
  clippy::expect_used,
  clippy::wildcard_enum_match_arm,
  clippy::panic
)]

use std::collections::HashMap;
use std::sync::Arc;

use callisto::combat::small_craft_dm;
use callisto::crew::{Crew, Engineer, Skills};
use callisto::entity::{Entities, Entity, Vec3};
use callisto::ship::{
  CounterMeasures, FeatureKind, Goal, Gun, Magazine, Post, Salvo, ShipDesignTemplate, Team, WeaponMount, WeaponType,
};
use callisto::software::{Software, SoftwareKind};
use callisto::warhead::Warhead;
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
  /// Small ships, drawn from every armed fighting design up to
  /// [`SKIRMISH_TONS`] (see [`skirmishers`]), the
  /// sides bought to about the same fighting strength, each ship's fittings
  /// varied (see [`vary`]), at any range from Medium to Distant. Drawn afresh for every
  /// game (see [`Kind::redrawn`]), so the network meets thousands of
  /// matchups and has to learn from what a ship is, not which ship it is.
  Skirmish,
  /// A fleet action, drawn afresh for every game as a skirmish is: one to
  /// three capital ships a side from every capital design, a screen of
  /// escorts in one or two squadrons, now and then a train of support
  /// ships, and craft aboard the capitals that have berths for them, each
  /// ship's fittings varied, the sides bought to about the same price.
  Battle,
  /// Mostly fighters: each side a swarm of armed craft in wings, now and then
  /// with one small ship among them, the sides bought to about the same
  /// fighting strength. Drawn afresh every game.
  Dogfight,
  /// Ships with fighters in support: each side has up to three small ships of
  /// its own, and Blue spends the rest of its budget on wings of craft. Red
  /// always holds where it starts, with half of Blue's craft. Drawn afresh
  /// every game.
  Escort,
  /// Fighters against ships: one side, Blue or Red, all craft, the other
  /// all ships, bought to about the same fighting strength. Drawn afresh
  /// every game.
  Strike,
}

impl Kind {
  /// The kind a pool entry names: `gen:capital`, `gen:carrier`,
  /// `gen:fleet`, `gen:skirmish`, `gen:battle`, `gen:dogfight`,
  /// `gen:escort` or `gen:strike`.
  #[must_use]
  pub fn parse(name: &str) -> Option<Kind> {
    match name.strip_prefix("gen:")? {
      "capital" => Some(Kind::Capital),
      "carrier" => Some(Kind::Carrier),
      "fleet" => Some(Kind::Fleet),
      "skirmish" => Some(Kind::Skirmish),
      "battle" => Some(Kind::Battle),
      "dogfight" => Some(Kind::Dogfight),
      "escort" => Some(Kind::Escort),
      "strike" => Some(Kind::Strike),
      _ => None,
    }
  }

  /// A pool entry `gen:<kind>:<seed>`, or `gen:<kind>@<seed>` for one
  /// fight kept as it is (see [`fixed`]): the kind and the seed it draws its
  /// fight from. A bare `gen:<kind>` is seed 0.
  #[must_use]
  pub fn parse_entry(entry: &str) -> Option<(Kind, u64)> {
    let rest = entry.strip_prefix("gen:")?;
    let (kind, seed) = rest.split_once([':', FIXED_MARK]).unwrap_or((rest, "0"));
    let kind = kind.strip_suffix(WORLD_MARK).unwrap_or(kind);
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
      Kind::Battle => "gen:battle",
      Kind::Dogfight => "gen:dogfight",
      Kind::Escort => "gen:escort",
      Kind::Strike => "gen:strike",
    }
  }

  /// Whether every game of this kind draws a new fight, from the game's own
  /// seed, rather than replaying the one its pool entry names.
  #[must_use]
  pub fn redrawn(self) -> bool {
    matches!(
      self,
      Kind::Skirmish | Kind::Battle | Kind::Dogfight | Kind::Escort | Kind::Strike
    )
  }
}

/// The mark on a pool entry's kind for a fight beside a world:
/// `gen:skirmish+world:3`.
pub const WORLD_MARK: &str = "+world";

/// The mark before a pool entry's seed for one fight played every game, as
/// drawn, rather than a kind drawn afresh each game: `gen:skirmish@3`. A
/// pool of fights found to be even ([`crate::calibrate`]) is written so.
pub const FIXED_MARK: char = '@';

/// Whether pool entry `entry` is one fight kept as drawn (see [`FIXED_MARK`]).
#[must_use]
pub fn fixed(entry: &str) -> bool {
  entry.strip_prefix("gen:").is_some_and(|rest| rest.contains(FIXED_MARK))
}

/// Whether pool entry `entry` is a generated fight beside a world.
#[must_use]
pub fn beside_a_world(entry: &str) -> bool {
  entry.strip_prefix("gen:").is_some_and(|rest| {
    rest
      .split([':', FIXED_MARK])
      .next()
      .is_some_and(|kind| kind.ends_with(WORLD_MARK))
  })
}

/// A kind of body a fight is fought beside: its radius in metres, drawn
/// evenly between the two, and its density in kg/m^3, which with the radius
/// gives its mass and so its pull.
struct BodyKind {
  radius: (f64, f64),
  density: f64,
  color: &'static str,
}

/// A rock too small to pull on anything, but big enough to hide behind.
const ROCK: BodyKind = BodyKind {
  radius: (2.0e5, 6.0e5),
  density: 2_500.0,
  color: "grey",
};
/// A moon: a sixth of a G on its surface at the size of ours.
const MOON: BodyKind = BodyKind {
  radius: (1.0e6, 2.5e6),
  density: 3_300.0,
  color: "grey",
};
/// A world: one G on its surface at the size of the Earth.
const WORLD: BodyKind = BodyKind {
  radius: (4.0e6, 7.0e6),
  density: 5_500.0,
  color: "blue",
};

/// The nearest a ship starts to a body's centre, in its radii: a world of
/// the Earth's size pulls at a quarter of a G there, which any drive holds.
pub const WORLD_CLEARANCE: f64 = 2.0;
/// How long a ship holding her opening velocity must stay that clear of a
/// body, in seconds: ten rounds, time enough for any drive to turn aside.
pub const WORLD_WARNING: f64 = 3_600.0;
/// How often a world has a moon going round it.
pub const MOON_SHARE: f64 = 0.3;

/// The mass of a ball of `radius` metres and `density` kg/m^3.
fn ball(radius: f64, density: f64) -> f64 {
  4.0 / 3.0 * std::f64::consts::PI * radius.powi(3) * density
}

/// Whether every ship of `world` starts, and stays for [`WORLD_WARNING`]
/// holding her velocity, at least [`WORLD_CLEARANCE`] radii from a body of
/// `radius` at `at` moving at `moving`.
fn clear_of(world: &Entities, at: Vec3, moving: Vec3, radius: f64) -> bool {
  use cgmath::InnerSpace;
  world.ships.values().all(|ship| {
    let out = ship.get_position() - at;
    let drift = ship.get_velocity() - moving;
    // Nearest she comes over the warning, on a straight line.
    let when = if drift.magnitude2() > 0.0 {
      (-out.dot(drift) / drift.magnitude2()).clamp(0.0, WORLD_WARNING)
    } else {
      0.0
    };
    (out + drift * when).magnitude() >= radius * WORLD_CLEARANCE
  })
}

/// Put a body near the fleets of `world`, whose two `sides` are its ships by
/// name, drawn from `seed`: a fight beside a world.
///
/// One time in three it sits between the fleets, near enough the line from
/// one to the other to hide them from each other; otherwise it is off to
/// one side, near enough that its pull is felt where they meet. It is a
/// world, a moon or a rock, whichever of those fits between the fleets, and
/// a world now and then has a moon going round it. No ship starts close to
/// a body or bound for one (see [`clear_of`]); if no place can be found for
/// one, the fight is left in empty space.
///
/// # Panics
/// Panics if the world drawn goes round a body that is not there, which would be a bug here.
pub fn add_worlds(world: &mut Entities, sides: &[(String, Vec<String>); 2], seed: u64) {
  use cgmath::InnerSpace;
  let mut rng = SmallRng::seed_from_u64(seed ^ 0x0B0D_1E5F_7E57_0001);
  let middle = |names: &[String]| {
    let at: Vec<Vec3> = names
      .iter()
      .filter_map(|name| world.ships.get(name))
      .map(callisto::entity::Entity::get_position)
      .collect();
    #[allow(clippy::cast_precision_loss)]
    let count = at.len().max(1) as f64;
    at.iter().fold(Vec3::new(0.0, 0.0, 0.0), |sum, at| sum + at) / count
  };
  let from = [middle(&sides[0].1), middle(&sides[1].1)];
  let line = from[1] - from[0];
  let apart = line.magnitude();
  if apart < 1.0 {
    return;
  }
  let along = line / apart;
  for _ in 0..20 {
    // The biggest kinds are the ones worth meeting, where they fit: a body
    // between the fleets leaves each of them room to start clear of it.
    let between = rng.gen_bool(1.0 / 3.0);
    let kinds: Vec<&BodyKind> = [&WORLD, &MOON, &ROCK]
      .into_iter()
      .filter(|kind| !between || kind.radius.1 * WORLD_CLEARANCE * 3.0 <= apart)
      .collect();
    let Some(kind) = kinds.get(rng.gen_range(0..kinds.len().max(1))) else {
      continue;
    };
    let radius = rng.gen_range(kind.radius.0..=kind.radius.1);
    // Some way off the line, in any direction round it.
    let any = Vec3::new(rng.gen_range(-1.0..=1.0), rng.gen_range(-1.0..=1.0), rng.gen_range(-1.0..=1.0));
    let across = any - along * any.dot(along);
    if across.magnitude() < 0.1 {
      continue;
    }
    let across = across.normalize();
    let at = if between {
      from[0] + line * rng.gen_range(0.3..=0.7) + across * radius * rng.gen_range(0.0..=1.5)
    } else {
      from[0] + line * rng.gen_range(0.0..=1.0) + across * radius * rng.gen_range(WORLD_CLEARANCE..=10.0)
    };
    if !clear_of(world, at, Vec3::new(0.0, 0.0, 0.0), radius) {
      continue;
    }
    world
      .add_planet(
        "World".to_string(),
        at,
        kind.color.to_string(),
        None,
        radius,
        ball(radius, kind.density),
        vec![],
      )
      .expect("a world with no primary can be added");
    if radius >= WORLD.radius.0 && rng.gen_bool(MOON_SHARE) {
      let small = rng.gen_range(ROCK.radius.0..=MOON.radius.0);
      let out = Vec3::new(rng.gen_range(-1.0..=1.0), 0.0, rng.gen_range(-1.0..=1.0));
      if out.magnitude() > 0.1 {
        let moon_at = at + out.normalize() * radius * rng.gen_range(6.0..=15.0);
        // Going round the world at up to a few kilometres a second, so
        // only where it starts is asked to be clear.
        if clear_of(world, moon_at, Vec3::new(0.0, 0.0, 0.0), small) {
          world
            .add_planet(
              "Moon".to_string(),
              moon_at,
              MOON.color.to_string(),
              Some("World".to_string()),
              small,
              ball(small, MOON.density),
              vec![],
            )
            .expect("a moon of the world just added can be added");
        }
      }
    }
    world.check_references().expect("the worlds just added name each other rightly");
    return;
  }
}

/// The capital designs: the four `docs/capital_ships_plan.md` step 7 built,
/// and War Fleets of the Fifth Frontier War ships refitted with meson screens
/// enough to stop half their own meson gun's average hit. A capital is only
/// matched with another within [`MATCHED_TONS`] of it, so the biggest may
/// meet only their own class.
pub const CAPITALS: [&str; 11] = [
  "Battle Rider - Hadrian",
  "Planetoid Monitor - Jaellemo",
  "Strike Carrier - Wind",
  "Light Cruiser - Valiant",
  "Light Carrier - Aairlu II Variant Alpha",
  "Fleet Destroyer - Sedapl Variant Alpha",
  "Fleet Security Vessel - Pe'chiaievl Variant Alpha",
  "Reserve Battleship - Kirkamshush Variant Alpha",
  "Battleship - Nechtliaz Variant Alpha",
  "Fleet Battleship - Chiqrr Variant Alpha",
  "Fleet Cruiser - Yinsha Variant Alpha",
];
/// The carriers among them, the craft they carry and how many berths they
/// have for them. A carrier with berths for several designs carries the one
/// named here.
pub const CARRIERS: [(&str, &str, u32); 3] = [
  ("Strike Carrier - Wind", "Mantis Fighter", 80),
  ("Planetoid Monitor - Jaellemo", "Heavy Fighter", 30),
  ("Fleet Cruiser - Yinsha Variant Alpha", "Shiapl Fighter", 30),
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
/// The share of games in which Red holds where it starts, in every kind but
/// [`Kind::Escort`], where it always does.
pub const HOLD_SHARE: f64 = 0.3;

/// A trained crew for `design`: skill 2 throughout, pilots 3 on craft,
/// a spare gunner for every launcher and sandcaster mount (so reloading is
/// free, as the capital designs have it), a second engineer and a sensor
/// operator on anything over 1,000 tons, leadership on a capital. A one-seat
/// ship has no gunners: her pilot fires her weapons.
///
/// # Arguments
/// * `design` - The design to crew.
///
/// # Returns
/// The crew.
#[must_use]
pub fn trained_crew(design: &ShipDesignTemplate) -> Crew {
  crew_at(design, 2)
}

/// A crew for `design` at `skill` throughout, laid out as [`trained_crew`]
/// lays it out: pilots one better on craft, the spare gunners, the second
/// engineer and sensor operator over 1,000 tons, leadership on a capital, and
/// no gunners on a one-seat ship.
///
/// # Arguments
/// * `design` - The design to crew.
/// * `skill` - The level of every skill, a one-seat pilot's gunnery included.
///
/// # Returns
/// The crew.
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
  if design.crew <= 1 {
    crew.set_pilot_gunnery(skill);
  } else {
    for _ in 0..design.weapons.len() + reloads {
      crew.add_gunnery(skill);
    }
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

/// How far apart in tonnage two ships may be and still face each other in
/// a matched capital fight: Red's ship in each place is one within this
/// ratio of Blue's.
pub const MATCHED_TONS: f64 = 1.25;

/// A design from `pool` within [`MATCHED_TONS`] of `blue`'s tonnage, `blue`
/// itself among them.
fn matching(rng: &mut SmallRng, pool: &[&'static str], blue: &str, tons: &dyn Fn(&str) -> u32) -> &'static str {
  let blue = f64::from(tons(blue));
  let near: Vec<&'static str> = pool
    .iter()
    .copied()
    .filter(|design| (f64::from(tons(design)) / blue).ln().abs() <= MATCHED_TONS.ln())
    .collect();
  near[rng.gen_range(0..near.len())]
}

/// Both sides of a capital, carrier or fleet fight, matched place by place:
/// the same number of capitals, carriers in the same places with the same
/// number of craft aboard, the same number of escorts, and in each place a
/// ship of about the same tonnage (see [`MATCHED_TONS`]). Unmatched, one
/// side drew two capitals and six escorts while the other drew one and two
/// often enough that most such fights were settled before a shot.
fn draw_pair(kind: Kind, rng: &mut SmallRng, tons: &dyn Fn(&str) -> u32) -> [Draw; 2] {
  let mut sides = [Team::Blue, Team::Red].map(|_| Draw {
    ships: Vec::new(),
    aboard: Vec::new(),
  });
  let capitals = rng.gen_range(1..=2);
  for n in 0..capitals {
    let carrier = match kind {
      Kind::Carrier => n == 0,
      Kind::Fleet => rng.gen_bool(0.7),
      _ => false,
    };
    let carriers: Vec<&'static str> = CARRIERS.iter().map(|(name, _, _)| *name).collect();
    let pool: &[&'static str] = if carrier { &carriers } else { &CAPITALS };
    let blue = pool[rng.gen_range(0..pool.len())];
    let red = matching(rng, pool, blue, tons);
    for (side, (design, team)) in sides.iter_mut().zip([(blue, Team::Blue), (red, Team::Red)]) {
      if carrier {
        let craft = CARRIERS.iter().find(|(name, _, _)| *name == design).map(|(_, craft, _)| *craft);
        side.aboard.extend(craft.map(|craft| (side.ships.len(), craft, 0)));
      }
      side.ships.push((design, format!("{team:?} Line")));
    }
  }
  let escorts = rng.gen_range(2..=if sides[0].aboard.is_empty() { 6 } else { 4 });
  for _ in 0..escorts {
    let blue = ESCORTS[rng.gen_range(0..ESCORTS.len())];
    let red = matching(rng, &ESCORTS, blue, tons);
    for (side, (design, team)) in sides.iter_mut().zip([(blue, Team::Blue), (red, Team::Red)]) {
      side.ships.push((design, format!("{team:?} Screen")));
    }
  }
  // A training game has at most MAX_SIDE ships a side, the network's slots,
  // and the craft aboard are the side's ships too: the air groups share what
  // the ships on the plot leave, at least LEAST_CRAFT a carrier, the same on
  // both sides place by place.
  let room = (MAX_SIDE - sides[0].ships.len()) as u32;
  let carriers = sides[0].aboard.len() as u32;
  for place in 0..sides[0].aboard.len() {
    let most = (room / carriers.max(1)).max(LEAST_CRAFT);
    let count = rng.gen_range(LEAST_CRAFT..=most);
    for side in &mut sides {
      side.aboard[place].2 = count;
    }
  }
  sides
}

fn place(rng: &mut SmallRng, fleet: &Fleet) -> Vec3 {
  let offset = Vec3::new(
    rng.gen_range(-SPREAD..=SPREAD),
    rng.gen_range(-SPREAD..=SPREAD),
    rng.gen_range(-SPREAD / 4.0..=SPREAD / 4.0),
  );
  fleet.centre + offset
}

/// The largest ship a skirmish draws, in tons: capitals are the fleet
/// actions' business.
pub const SKIRMISH_TONS: u32 = 5_000;
/// The most ships a skirmish side fields.
pub const SKIRMISH_SIDE: usize = 10;
/// What a skirmish side has to spend, in megacredits, drawn evenly on a log scale:
/// from a flight of fighters or a lone trader to a squadron of escorts.
pub const SKIRMISH_BUDGET: (f64, f64) = (40.0, 3_000.0);
/// How far apart a skirmish opens, in metres: from inside Medium to past
/// Very Long, drawn evenly on a log scale so close fights are as common as
/// long ones.
pub const SKIRMISH_APART: (f64, f64) = (3.0e6, 6.5e7);
/// How far a skirmisher may sit from her side's middle, in metres.
pub const SKIRMISH_SPREAD: f64 = 5.0e5;

/// Whether a design carries anything to attack with: sand and point defence
/// alone do not count.
fn armed(design: &ShipDesignTemplate) -> bool {
  design.weapons.iter().any(|weapon| {
    weapon
      .kinds()
      .iter()
      .any(|kind| !matches!(kind, WeaponType::Sand | WeaponType::PointDefense))
  })
}

/// Whether a design's magazine states missiles or torpedoes of any type but
/// the standard one.
///
/// # Arguments
/// * `design` - The design.
///
/// # Returns
/// `true` if it carries at least one of another type.
fn carries_special_munitions(design: &ShipDesignTemplate) -> bool {
  [WeaponType::Missile, WeaponType::Torpedo].into_iter().any(|kind| {
    Warhead::for_kind(kind)
      .iter()
      .any(|warhead| !warhead.is_standard() && design.magazine.count(kind, *warhead) > 0)
  })
}

/// The designs `wanted` picks out, in name order so a seed always draws the
/// same fight. Never one that carries special munitions: the network is not
/// told a missile's type, so it cannot learn to use or face one.
fn designs_where<S: std::hash::BuildHasher>(
  designs: &HashMap<String, Arc<ShipDesignTemplate>, S>, wanted: impl Fn(&ShipDesignTemplate) -> bool,
) -> Vec<Arc<ShipDesignTemplate>> {
  let mut eligible: Vec<Arc<ShipDesignTemplate>> = designs
    .values()
    .filter(|design| !carries_special_munitions(design) && wanted(design))
    .cloned()
    .collect();
  eligible.sort_by(|a, b| a.name.cmp(&b.name));
  eligible
}

/// The roles a skirmish draws from: ships built to fight. A trader, scout or
/// courier with a turret or two lost nearly every skirmish it was bought
/// into, so a side that drew them was beaten before the first round.
const SKIRMISH_ROLES: [&str; 7] = [
  "Warship",
  "Gunship",
  "Cruiser",
  "Escort",
  "Raider",
  "Fighter",
  "Small Craft",
];
/// Designs left out of a skirmish although their role fits: corsairs as sold,
/// with a few beam turrets, where every one the books field has been refitted
/// with bays and barbettes (the Lionsbane is one, and stays).
const UNREFITTED: [&str; 3] = ["Corsair", "Corsair - Type P", "Corsair - Big Bad Wolf"];

/// The designs a skirmish draws from: every armed design up to
/// [`SKIRMISH_TONS`] in a fighting role, small craft among them.
fn skirmishers<S: std::hash::BuildHasher>(
  designs: &HashMap<String, Arc<ShipDesignTemplate>, S>,
) -> Vec<Arc<ShipDesignTemplate>> {
  designs_where(designs, |design| {
    design.displacement <= SKIRMISH_TONS
      && armed(design)
      && has_role(design, &SKIRMISH_ROLES)
      && !UNREFITTED.contains(&design.name.as_str())
  })
}

/// What a design costs, for matching sides: its price where the data sheet
/// gives one, otherwise a quarter of a megacredit a ton.
fn price(design: &ShipDesignTemplate) -> f64 {
  design.cost_mcr.unwrap_or_else(|| f64::from(design.displacement) * 0.25)
}

/// The armours a design's guns are rated against, the mean taken: from a
/// trader's none to a heavy fighter's.
const RATED_ARMOURS: [u32; 4] = [0, 4, 8, 12];
/// The shots a design's armour and hull are rated against: a pulse laser's
/// 2D and a missile's 4D.
const RATED_SHOTS: [u32; 2] = [2, 4];
/// What a salvo is worth against its dice: point defence, flight time and
/// empty magazines take most of it. Fitted, with the two below, to who won
/// 3,800 generated fights played by the fleet network.
const SALVO_SHARE: f64 = 0.25;
/// The DM a bay weapon is rated at: DM-4 against craft of 100 tons or less
/// (High Guard p. 31), the targets a bay most often meets in these fights.
const RATED_BAY_DM: i32 = -4;
/// How much of the shots Evade and a craft's size turn aside counts: the
/// root of it. The pilots do not fly as evasively as the dice would allow.
const MISS_POWER: f64 = 0.5;

/// The chance a skill-1 gunner hits: 8 or more on 2D + 1 + `dm`.
///
/// # Arguments
/// * `dm` - Every DM on the attack roll besides the gunner's skill.
///
/// # Returns
/// The chance, from 0 to 1.
fn hit_chance(dm: i32) -> f64 {
  let rolls = (1..=6).flat_map(|a| (1..=6).map(move |b| a + b));
  f64::from(u8::try_from(rolls.filter(|roll| roll + 1 + dm >= 8).count()).unwrap_or(36)) / 36.0
}

/// What a hit does to the hull, on average, before any Damage Multiple.
///
/// # Arguments
/// * `dice` - How many D6 of damage the hit rolls.
/// * `bonus` - Damage added to the roll.
/// * `armour` - The armour taken off the total.
///
/// # Returns
/// The mean of `dice`D + `bonus` less `armour`, no total counting below 0.
fn through(dice: u32, bonus: u32, armour: u32) -> f64 {
  let past = |total: u32| f64::from((total + bonus).saturating_sub(armour));
  if dice > 12 {
    // So many dice the spread hardly matters against armour.
    return (3.5 * f64::from(dice) + f64::from(bonus) - f64::from(armour)).max(0.0);
  }
  let mut odds = vec![1.0];
  for _ in 0..dice {
    let mut next = vec![0.0; odds.len() + 6];
    for (total, chance) in odds.iter().enumerate() {
      for face in 1..=6 {
        next[total + face] += chance / 6.0;
      }
    }
    odds = next;
  }
  (0u32..).zip(&odds).map(|(total, chance)| chance * past(total)).sum()
}

/// An estimate, for comparing designs, of the hull damage a design's guns do
/// in a round, each fired by a skill-1 gunner, on average over
/// [`RATED_ARMOURS`].
///
/// Guns of a kind in one turret fire as one shot with their bonus, a
/// launcher's whole salvo counts at [`SALVO_SHARE`] and a bay fires at
/// [`RATED_BAY_DM`]. Sand, point defence, ion guns and bombardment weapons
/// count for nothing. It is simpler than `callisto::combat`: it leaves out
/// the Effect of the attack roll, range and screens, and takes armour off
/// after adding a turret's bonus where combat takes it off before. The
/// constants are fitted to the formula as it stands, so a change to it means
/// fitting them, and calibrating the pools, again.
///
/// # Arguments
/// * `design` - The design to rate.
///
/// # Returns
/// Hull points a round; 0 for a design with nothing that harms a hull.
fn firepower(design: &ShipDesignTemplate) -> f64 {
  design
    .weapons
    .iter()
    .map(|weapon| {
      let mounts = f64::from(weapon.count);
      weapon
        .kinds()
        .into_iter()
        .filter_map(|kind| Some((kind, kind.profile(&weapon.mount)?)))
        .filter(|(kind, profile)| {
          !matches!(kind, WeaponType::Sand | WeaponType::PointDefense) && !profile.ion && !profile.bombardment
        })
        .map(|(kind, profile)| {
          let guns = u32::try_from(weapon.guns.iter().filter(|gun| gun.kind == kind).count()).unwrap_or(1);
          let dice = u32::from(profile.damage_dice);
          let shot = |armour: u32| {
            let armour = armour.saturating_sub(u32::from(profile.ap));
            match profile.salvo {
              Some(Salvo::PerGun) => f64::from(guns) * through(dice, 0, armour),
              Some(Salvo::Fixed(size)) => f64::from(size) * through(dice, 0, armour),
              None => through(dice, (guns - 1) * dice, armour) * f64::from(weapon.mount.damage_multiple()),
            }
          };
          let mean: f64 = RATED_ARMOURS.iter().map(|&armour| shot(armour)).sum::<f64>() / RATED_ARMOURS.len() as f64;
          let bay_dm = if matches!(weapon.mount, WeaponMount::Bay(_)) && profile.salvo.is_none() {
            RATED_BAY_DM
          } else {
            0
          };
          let share = if profile.salvo.is_some() { SALVO_SHARE } else { 1.0 };
          mounts * hit_chance(profile.hit_mod + bay_dm) * mean * share
        })
        .sum::<f64>()
    })
    .sum()
}

/// How much fire a design stands: its hull, stretched by how much of the
/// [`RATED_SHOTS`] its armour stops and, to [`MISS_POWER`], how many miss for
/// its Evade and, a craft, its size.
///
/// # Arguments
/// * `design` - The design to rate.
///
/// # Returns
/// The hull points an unarmoured ship that dodges nothing would need to stand
/// as much.
fn toughness(design: &ShipDesignTemplate) -> f64 {
  let bare: f64 = RATED_SHOTS.iter().map(|&dice| through(dice, 0, 0)).sum();
  let armoured: f64 = RATED_SHOTS.iter().map(|&dice| through(dice, 0, design.armor)).sum();
  let evade = design
    .software
    .iter()
    .filter(|software| software.kind == SoftwareKind::Evade)
    .map(|software| i32::from(software.level))
    .max()
    .unwrap_or(0);
  let dm = small_craft_dm(design.displacement) - evade;
  let missed = hit_chance(0) / hit_chance(dm).max(1.0 / 36.0);
  f64::from(design.hull) * bare / armoured.max(0.05) * missed.powf(MISS_POWER)
}

/// A design's fighting strength, for matching sides: the root of its
/// firepower times its toughness, so that a side's strength is about the sum
/// of its ships' (Lanchester's square law).
///
/// # Arguments
/// * `design` - The design to rate.
///
/// # Returns
/// The strength, which means something only beside another design's; 0 for a
/// design with no [`firepower`].
fn strength(design: &ShipDesignTemplate) -> f64 {
  (firepower(design) * toughness(design)).sqrt()
}

/// What a design is worth to a side: its [`strength`] in megacredits, at
/// what a typical design pays for strength. Price alone does not say how well
/// a design fights, least of all a fighter's, several times stronger for its
/// cost than most ships.
struct Rating {
  /// Megacredits a unit of [`strength`], the median over the designs rated.
  scale: f64,
}

impl Rating {
  /// Sets the scale from every armed design up to [`SKIRMISH_TONS`].
  ///
  /// # Arguments
  /// * `designs` - Every design there is, by name.
  ///
  /// # Returns
  /// The rating, its scale 1 if no design can be rated.
  fn new<S: std::hash::BuildHasher>(designs: &HashMap<String, Arc<ShipDesignTemplate>, S>) -> Self {
    let mut ratios: Vec<f64> = designs_where(designs, |design| design.displacement <= SKIRMISH_TONS && armed(design))
      .iter()
      .filter(|design| strength(design) > 0.0)
      .map(|design| price(design) / strength(design))
      .collect();
    ratios.sort_by(f64::total_cmp);
    Rating {
      scale: ratios.get(ratios.len() / 2).copied().unwrap_or(1.0),
    }
  }

  /// What a design is worth.
  ///
  /// # Arguments
  /// * `design` - The design to rate.
  ///
  /// # Returns
  /// Its worth in megacredits, at least 1.
  fn of(&self, design: &ShipDesignTemplate) -> f64 {
    (self.scale * strength(design)).max(1.0)
  }
}

/// Buys ships of one design, or a mix of up to three, drawn from the designs
/// the budget suits: none so strong that one breaks it, none so weak that
/// `most` of them leave most of it unspent. Buys until one more ship would
/// take the spending further from the budget.
///
/// # Arguments
/// * `rng` - Draws the designs.
/// * `pool` - The designs to choose from. Must not be empty.
/// * `budget` - What to spend, in megacredits of `rating`'s worth.
/// * `most` - The most ships to buy.
/// * `rating` - What each design is worth.
///
/// # Returns
/// The ships in the order bought, a design apiece: at least one, unless
/// `most` is 0.
///
/// # Panics
/// If `pool` is empty.
fn buy(
  rng: &mut SmallRng, pool: &[Arc<ShipDesignTemplate>], budget: f64, most: usize, rating: &Rating,
) -> Vec<Arc<ShipDesignTemplate>> {
  let worth = |design: &ShipDesignTemplate| rating.of(design);
  let suits = |design: &&Arc<ShipDesignTemplate>| {
    let worth = worth(design);
    worth <= budget * 1.25 && worth * most as f64 >= budget * 0.75
  };
  let mut suited: Vec<&Arc<ShipDesignTemplate>> = pool.iter().filter(suits).collect();
  if suited.is_empty() {
    // Nothing fits: the design nearest the budget, alone.
    suited.extend(
      pool
        .iter()
        .min_by(|a, b| (worth(a) / budget).ln().abs().total_cmp(&(worth(b) / budget).ln().abs())),
    );
  }
  let kinds = if rng.gen_bool(0.5) { 1 } else { rng.gen_range(2..=3) };
  let picks: Vec<&Arc<ShipDesignTemplate>> = (0..kinds).map(|_| suited[rng.gen_range(0..suited.len())]).collect();
  let mut side: Vec<Arc<ShipDesignTemplate>> = Vec::new();
  let mut spent = 0.0;
  while side.len() < most {
    // The picks in turn, passing over one too dear for what is left: a mix
    // of a cheap design and a dear one would otherwise stop at the first
    // ship, far short of the budget.
    let Some(design) = (0..picks.len())
      .map(|turn| picks[(side.len() + turn) % picks.len()])
      .find(|design| side.is_empty() || spent + worth(design) / 2.0 <= budget)
    else {
      break;
    };
    spent += worth(design);
    side.push(Arc::clone(design));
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
  let budget = rng.gen_range(SKIRMISH_BUDGET.0.ln()..=SKIRMISH_BUDGET.1.ln()).exp();
  // Both sides spend the same: a fight one side has won before it starts
  // teaches nothing (see `crate::calibrate`).
  let rating = Rating::new(designs);
  let blue = buy(&mut rng, &pool, budget, SKIRMISH_SIDE, &rating);
  let red = buy(&mut rng, &pool, budget, SKIRMISH_SIDE, &rating);
  let apart = rng.gen_range(SKIRMISH_APART.0.ln()..=SKIRMISH_APART.1.ln()).exp();
  let closing = rng.gen_range(0.0..=5_000.0);
  let hold = rng.gen_bool(HOLD_SHARE);
  let fleets = [
    (Team::Blue, Vec3::new(0.0, 0.0, 0.0), Vec3::new(closing, 0.0, 0.0), false, blue),
    (Team::Red, Vec3::new(apart, 0.0, 0.0), Vec3::new(0.0, 0.0, 0.0), hold, red),
  ];
  for (team, centre, velocity, hold, ships) in fleets {
    // A squadron a design, numbered in the order the designs were bought.
    let mut flown: Vec<&str> = Vec::new();
    for (n, base) in ships.iter().enumerate() {
      let design = Arc::new(vary(base, &mut rng));
      let skill = rng.gen_range(1..=3);
      let name = format!("{team:?} {}", n + 1);
      let at = centre + scatter(&mut rng, SKIRMISH_SPREAD);
      if !flown.contains(&base.name.as_str()) {
        flown.push(&base.name);
      }
      let squadron = flown.iter().position(|name| *name == base.name).map_or(1, |at| at + 1);
      world.add_ship(name.clone(), at, velocity, &design, Some(crew_at(&design, skill)), None);
      let ship = world.ships.get_mut(&name).unwrap();
      ship.team = Some(team);
      ship.squadron = Some(format!("{team:?} Squadron {squadron}"));
      if hold {
        ship.goal = Some(Goal::Hold);
        ship.post = Some(Post::At([centre.x, centre.y, centre.z]));
      }
    }
  }
}

/// A place within `spread` metres of a fleet's middle, flatter than wide.
fn scatter(rng: &mut SmallRng, spread: f64) -> Vec3 {
  Vec3::new(
    rng.gen_range(-spread..=spread),
    rng.gen_range(-spread..=spread),
    rng.gen_range(-spread / 4.0..=spread / 4.0),
  )
}

/// The smallest ship of the line a fleet action draws, in tons.
pub const CAPITAL_TONS: u32 = 20_000;
/// The smallest escort or support ship it draws.
pub const ESCORT_TONS: u32 = 400;
/// What a fleet has to spend on its line, in megacredits, drawn evenly on a log
/// scale: from one light cruiser to three battle riders.
pub const BATTLE_BUDGET: (f64, f64) = (25_000.0, 140_000.0);
/// The most capital ships in a fleet's line.
pub const LINE: usize = 3;
/// The most escorts in a fleet's screen, and the fewest.
pub const SCREEN: (usize, usize) = (2, 6);
/// The most support ships in a fleet's train.
pub const TRAIN: usize = 2;
/// The most craft in a wing: a carrier's air group flies as several.
pub const WING: usize = 8;
/// How far apart a fleet action opens, in metres: from Very Long to well
/// past Distant, drawn evenly on a log scale.
pub const BATTLE_APART: (f64, f64) = (3.0e7, 1.2e8);
/// The roles a screen is drawn from, and a train.
const ESCORT_ROLES: [&str; 4] = ["Escort", "Cruiser", "Warship", "Gunship"];
const SUPPORT_ROLES: [&str; 5] = ["Support", "Utility", "Transport", "Carrier", "Courier"];

/// Whether a design's role is one of `roles`.
fn has_role(design: &ShipDesignTemplate, roles: &[&str]) -> bool {
  design.role.as_deref().is_some_and(|role| roles.contains(&role))
}

/// The largest craft each of a design's berths takes, one entry a berth.
fn berths(design: &ShipDesignTemplate) -> Vec<u32> {
  design
    .features
    .iter()
    .filter_map(|feature| match feature.kind {
      Some(FeatureKind::DockingSpace { craft_tons, count } | FeatureKind::FullHangar { craft_tons, count }) => {
        Some(std::iter::repeat_n(craft_tons, count as usize))
      }
      _ => None,
    })
    .flatten()
    .collect()
}

/// One ship of a fleet action: her design, her squadron and her crew's skill.
struct Posted {
  design: Arc<ShipDesignTemplate>,
  squadron: String,
  skill: u8,
  /// The craft she carries: their design, already refitted, and how many.
  craft: Option<(Arc<ShipDesignTemplate>, usize)>,
}

/// One side of a fleet action, to about `budget`: the line, the screen in
/// one or two squadrons, a train some of the time, and the craft aboard.
/// Every squadron has a crew skill of its own, and no side has more than
/// [`MAX_SIDE`] ships, craft included.
fn battle_side(rng: &mut SmallRng, pools: &BattlePools, budget: f64, team: Team) -> Vec<Posted> {
  let mut side: Vec<Posted> = Vec::new();
  // The line: capitals while one more keeps the spending near the budget.
  let line_skill = rng.gen_range(1..=3);
  let mut spent = 0.0;
  while side.len() < LINE {
    let within: Vec<&Arc<ShipDesignTemplate>> = pools
      .capitals
      .iter()
      .filter(|design| side.is_empty() || spent + price(design) / 2.0 <= budget)
      .collect();
    if within.is_empty() {
      break;
    }
    // The first is one the budget suits, if any is: a small budget does not
    // open with the dearest ship afloat.
    let suited: Vec<&Arc<ShipDesignTemplate>> =
      within.iter().copied().filter(|design| price(design) <= budget * 1.25).collect();
    let from = if suited.is_empty() { &within } else { &suited };
    let design = from[rng.gen_range(0..from.len())];
    spent += price(design);
    side.push(Posted {
      design: Arc::new(vary(design, rng)),
      squadron: format!("{team:?} Line"),
      skill: line_skill,
      craft: None,
    });
  }
  // The screen: one to three escort designs, in one squadron or, when there
  // are enough of them, a screen and a van.
  let escorts = rng.gen_range(SCREEN.0..=SCREEN.1);
  let kinds = rng.gen_range(1..=3);
  let picks: Vec<&Arc<ShipDesignTemplate>> = (0..kinds)
    .map(|_| &pools.escorts[rng.gen_range(0..pools.escorts.len())])
    .collect();
  let van = if escorts >= 4 && rng.gen_bool(0.5) {
    escorts / 2
  } else {
    0
  };
  let (screen_skill, van_skill) = (rng.gen_range(1..=3), rng.gen_range(1..=3));
  for n in 0..escorts {
    let (squadron, skill) = if n < van {
      ("Van", van_skill)
    } else {
      ("Screen", screen_skill)
    };
    side.push(Posted {
      design: Arc::new(vary(picks[n % picks.len()], rng)),
      squadron: format!("{team:?} {squadron}"),
      skill,
      craft: None,
    });
  }
  // The train: support ships, most of the time none or one.
  let train = [0, 0, 1, 1, TRAIN][rng.gen_range(0..5)];
  let train_skill = rng.gen_range(1..=3);
  for _ in 0..train {
    side.push(Posted {
      design: Arc::new(vary(&pools.support[rng.gen_range(0..pools.support.len())], rng)),
      squadron: format!("{team:?} Train"),
      skill: train_skill,
      craft: None,
    });
  }
  // The craft: the capitals with berths sail with them most of the time,
  // sharing the slots the ships on the plot leave.
  let carriers: Vec<usize> = (0..side.len())
    .filter(|n| !berths(&side[*n].design).is_empty() && rng.gen_bool(0.7))
    .collect();
  let mut room = MAX_SIDE - side.len();
  for (k, carrier) in carriers.iter().enumerate() {
    let berths = berths(&side[*carrier].design);
    let largest = berths.iter().copied().max().unwrap_or(0);
    let fit: Vec<&Arc<ShipDesignTemplate>> = pools.craft.iter().filter(|craft| craft.displacement <= largest).collect();
    let share = (room / (carriers.len() - k)).min(berths.len());
    if fit.is_empty() || share == 0 {
      continue;
    }
    let design = fit[rng.gen_range(0..fit.len())];
    let fitting = berths.iter().filter(|berth| design.displacement <= **berth).count();
    let count = rng.gen_range(share.min(2)..=share).min(fitting);
    room -= count;
    side[*carrier].craft = Some((Arc::new(vary(design, rng)), count));
  }
  side
}

/// The designs a fleet action draws from.
struct BattlePools {
  capitals: Vec<Arc<ShipDesignTemplate>>,
  escorts: Vec<Arc<ShipDesignTemplate>>,
  support: Vec<Arc<ShipDesignTemplate>>,
  craft: Vec<Arc<ShipDesignTemplate>>,
}

/// A fleet action for `seed`: see [`Kind::Battle`].
fn battle<S: std::hash::BuildHasher>(
  seed: u64, designs: &HashMap<String, Arc<ShipDesignTemplate>, S>, world: &mut Entities,
) {
  let mut rng = SmallRng::seed_from_u64(seed ^ 0x4241_5454_4C45_2121);
  let small = |design: &ShipDesignTemplate| (ESCORT_TONS..CAPITAL_TONS).contains(&design.displacement);
  let pools = BattlePools {
    capitals: designs_where(designs, |design| design.displacement >= CAPITAL_TONS && armed(design)),
    escorts: designs_where(designs, |design| {
      small(design) && armed(design) && has_role(design, &ESCORT_ROLES)
    }),
    support: designs_where(designs, |design| small(design) && has_role(design, &SUPPORT_ROLES)),
    craft: designs_where(designs, |design| design.displacement < 100 && armed(design)),
  };
  assert!(
    !pools.capitals.is_empty() && !pools.escorts.is_empty() && !pools.support.is_empty() && !pools.craft.is_empty(),
    "no designs a fleet action can draw"
  );
  let budget = rng.gen_range(BATTLE_BUDGET.0.ln()..=BATTLE_BUDGET.1.ln()).exp();
  let apart = rng.gen_range(BATTLE_APART.0.ln()..=BATTLE_APART.1.ln()).exp();
  let closing = rng.gen_range(0.0..=CLOSING.1);
  let hold = rng.gen_bool(HOLD_SHARE);
  let fleets = [
    (Team::Blue, Vec3::new(0.0, 0.0, 0.0), Vec3::new(closing, 0.0, 0.0), false),
    (Team::Red, Vec3::new(apart, 0.0, 0.0), Vec3::new(0.0, 0.0, 0.0), hold),
  ];
  for (team, centre, velocity, hold) in fleets {
    let side = battle_side(&mut rng, &pools, budget, team);
    let post = |ship: &mut callisto::ship::Ship, squadron: String| {
      ship.team = Some(team);
      ship.squadron = Some(squadron);
      if hold {
        ship.goal = Some(Goal::Hold);
        ship.post = Some(Post::At([centre.x, centre.y, centre.z]));
      }
    };
    for (n, posted) in side.iter().enumerate() {
      let name = format!("{team:?} {}", n + 1);
      let at = centre + scatter(&mut rng, SPREAD);
      let crew = crew_at(&posted.design, posted.skill);
      world.add_ship(name.clone(), at, velocity, &posted.design, Some(crew), None);
      post(world.ships.get_mut(&name).unwrap(), posted.squadron.clone());
      let Some((craft, count)) = &posted.craft else { continue };
      let skill = rng.gen_range(1..=3);
      for k in 0..*count {
        let wing = format!("{name} Wing {}", k / WING + 1);
        let craft_name = format!("{wing}-{:02}", k % WING + 1);
        world.add_ship(craft_name.clone(), at, velocity, craft, Some(crew_at(craft, skill)), None);
        post(world.ships.get_mut(&craft_name).unwrap(), wing);
        world
          .embark_ship(&craft_name, &name)
          .unwrap_or_else(|e| panic!("{craft_name} aboard {name}: {e}"));
      }
    }
  }
}

/// What a fighter fight's side has to spend, in megacredits, drawn evenly
/// on a log scale: from a few fighters to a couple of squadrons of them.
pub const FIGHTER_BUDGET: (f64, f64) = (50.0, 300.0);
/// The most craft a side fields in a fighter fight.
pub const FIGHTERS: usize = 16;
/// What an escort fight's attacker aims to spend, in megacredits of fighting
/// strength ([`Rating`]), drawn evenly on a log scale. It may end a little
/// over. Little enough that the fight is settled within a game's rounds.
pub const ESCORT_BUDGET: (f64, f64) = (150.0, 1_000.0);
/// The most ships a side brings to an escort fight, besides its craft.
pub const ESCORT_SHIPS: usize = 3;
/// The most craft flying in support of the attacker's ships in an escort
/// fight: beside two ships, the rest of the network's [`MAX_SIDE`] slots. The
/// defender has half as many as the attacker.
pub const SUPPORT: usize = MAX_SIDE - 2;
/// The share of an escort side's budget spent on its ships; the rest buys
/// its craft.
pub const SHIPS_SHARE: (f64, f64) = (0.3, 0.6);
/// The share of dogfights in which a side brings one small ship.
pub const DOGFIGHT_SHIP: f64 = 0.4;

/// A fighter fight's ships, a side: each design bought, with the squadron
/// it flies in.
type Bought = Vec<(Arc<ShipDesignTemplate>, String)>;

/// Buys craft for a side, in wings of at most [`WING`].
///
/// # Arguments
/// * `rng` - Draws the designs.
/// * `craft` - The designs to choose from. Must not be empty.
/// * `budget` - What to spend, in megacredits of `rating`'s worth.
/// * `most` - The most craft to buy.
/// * `team` - The side they fly for, which names the wings.
/// * `rating` - What each design is worth.
///
/// # Returns
/// Each craft's design and the name of her wing.
///
/// # Panics
/// If `craft` is empty.
fn wings(
  rng: &mut SmallRng, craft: &[Arc<ShipDesignTemplate>], budget: f64, most: usize, team: Team, rating: &Rating,
) -> Bought {
  in_wings(buy(rng, craft, budget, most, rating), team)
}

/// Forms a side's craft into wings of at most [`WING`], in order.
///
/// # Arguments
/// * `craft` - Each craft's design.
/// * `team` - The side they fly for, which names the wings.
///
/// # Returns
/// Each craft's design and the name of her wing.
fn in_wings(craft: impl IntoIterator<Item = Arc<ShipDesignTemplate>>, team: Team) -> Bought {
  craft
    .into_iter()
    .enumerate()
    .map(|(n, design)| (design, format!("{team:?} Wing {}", n / WING + 1)))
    .collect()
}

/// Buys ships for a side, a squadron a design.
///
/// # Arguments
/// * `rng` - Draws the designs.
/// * `ships` - The designs to choose from. Must not be empty.
/// * `budget` - What to spend, in megacredits of `rating`'s worth.
/// * `most` - The most ships to buy.
/// * `team` - The side they fly for, which names the squadrons.
/// * `rating` - What each design is worth.
///
/// # Returns
/// Each ship's design and the name of her squadron.
///
/// # Panics
/// If `ships` is empty.
fn squadrons(
  rng: &mut SmallRng, ships: &[Arc<ShipDesignTemplate>], budget: f64, most: usize, team: Team, rating: &Rating,
) -> Bought {
  let bought = buy(rng, ships, budget, most, rating);
  let mut flown: Vec<String> = Vec::new();
  bought
    .into_iter()
    .map(|design| {
      if !flown.contains(&design.name) {
        flown.push(design.name.clone());
      }
      let squadron = flown.iter().position(|name| *name == design.name).map_or(1, |at| at + 1);
      (design, format!("{team:?} Squadron {squadron}"))
    })
    .collect()
}

/// Draws both sides of an escort fight: ships of each side's own to one
/// budget, wings of craft for Blue, who attacks, and every other one of those
/// craft for Red, who defends. The defender wins if any of its force is still
/// at its post when time runs out, which full wings make too easy.
///
/// # Arguments
/// * `rng` - Draws the designs.
/// * `ships` - The ship designs to choose from. Must not be empty.
/// * `craft` - The craft designs to choose from. Must not be empty.
/// * `budget` - What the attacker spends, in megacredits of `rating`'s worth.
/// * `rating` - What each design is worth.
///
/// # Returns
/// Blue's side, then Red's, each with its ships first.
///
/// # Panics
/// If `ships` or `craft` is empty.
fn escort_sides(
  rng: &mut SmallRng, ships: &[Arc<ShipDesignTemplate>], craft: &[Arc<ShipDesignTemplate>], budget: f64,
  rating: &Rating,
) -> Vec<Bought> {
  let for_ships = budget * rng.gen_range(SHIPS_SHARE.0..=SHIPS_SHARE.1);
  let mut attacker = squadrons(rng, ships, for_ships, ESCORT_SHIPS, Team::Blue, rating);
  let mut defender = squadrons(rng, ships, for_ships, ESCORT_SHIPS, Team::Red, rating);
  let most = SUPPORT.min(MAX_SIDE - attacker.len());
  let bought = buy(rng, craft, budget - for_ships, most, rating);
  defender.extend(in_wings(bought.iter().step_by(2).cloned(), Team::Red));
  attacker.extend(in_wings(bought, Team::Blue));
  vec![attacker, defender]
}

/// Draws one side of a dogfight: craft in wings, and some of the time one
/// small ship among them.
///
/// # Arguments
/// * `rng` - Draws the designs.
/// * `ships` - The ship designs to choose from. Must not be empty.
/// * `craft` - The craft designs to choose from. Must not be empty.
/// * `budget` - What the side spends, in megacredits of `rating`'s worth.
/// * `team` - The side.
/// * `rating` - What each design is worth.
///
/// # Returns
/// The side, its ship first if it has one.
///
/// # Panics
/// If `ships` or `craft` is empty.
fn dogfight_side(
  rng: &mut SmallRng, ships: &[Arc<ShipDesignTemplate>], craft: &[Arc<ShipDesignTemplate>], budget: f64, team: Team,
  rating: &Rating,
) -> Bought {
  let mut side = Bought::new();
  let mut left = budget;
  if rng.gen_bool(DOGFIGHT_SHIP) {
    let share = rng.gen_range(0.2..=0.4);
    side = squadrons(rng, ships, budget * share, 1, team, rating);
    left -= side.iter().map(|(design, _)| rating.of(design)).sum::<f64>();
  }
  side.extend(wings(rng, craft, left.max(budget * 0.3), FIGHTERS, team, rating));
  side
}

/// Draws a dogfight, an escort fight or a strike: see [`Kind::Dogfight`],
/// [`Kind::Escort`] and [`Kind::Strike`].
///
/// # Arguments
/// * `kind` - Which of the three.
/// * `seed` - The same seed and designs give the same fight.
/// * `designs` - Every ship design, by name.
/// * `world` - The empty world the ships are put in.
///
/// # Panics
/// If `kind` is not one of the three, or `designs` has no armed craft or no
/// armed ship small enough.
fn fighter_fight<S: std::hash::BuildHasher>(
  kind: Kind, seed: u64, designs: &HashMap<String, Arc<ShipDesignTemplate>, S>, world: &mut Entities,
) {
  let mut rng = SmallRng::seed_from_u64(seed ^ 0x4649_4748_5445_5253 ^ kind as u64);
  let craft = designs_where(designs, |design| design.displacement < 100 && armed(design));
  let ships = designs_where(designs, |design| {
    (100..=SKIRMISH_TONS).contains(&design.displacement) && armed(design)
  });
  assert!(!craft.is_empty() && !ships.is_empty(), "no designs a fighter fight can draw");
  let rating = Rating::new(designs);
  let teams = [Team::Blue, Team::Red];
  // Only a strike uses the side drawn, but every kind draws it, so that a
  // seed keeps its fight.
  let mut budget_and_side = |(least, most): (f64, f64)| {
    let budget = rng.gen_range(least.ln()..=most.ln()).exp();
    (budget, rng.gen_bool(0.5))
  };
  let sides: Vec<Bought> = match kind {
    Kind::Dogfight => {
      let (budget, _) = budget_and_side(FIGHTER_BUDGET);
      teams
        .into_iter()
        .map(|team| dogfight_side(&mut rng, &ships, &craft, budget, team, &rating))
        .collect()
    }
    Kind::Escort => {
      let (budget, _) = budget_and_side(ESCORT_BUDGET);
      escort_sides(&mut rng, &ships, &craft, budget, &rating)
    }
    Kind::Strike => {
      let (budget, fighters_are_blue) = budget_and_side(FIGHTER_BUDGET);
      teams
        .into_iter()
        .map(|team| {
          if (team == Team::Blue) == fighters_are_blue {
            wings(&mut rng, &craft, budget, FIGHTERS, team, &rating)
          } else {
            squadrons(&mut rng, &ships, budget, SKIRMISH_SIDE, team, &rating)
          }
        })
        .collect()
    }
    Kind::Capital | Kind::Carrier | Kind::Fleet | Kind::Skirmish | Kind::Battle => {
      panic!("{kind:?} is not a fighter fight")
    }
  };
  let apart = rng.gen_range(SKIRMISH_APART.0.ln()..=SKIRMISH_APART.1.ln()).exp();
  let closing = rng.gen_range(0.0..=5_000.0);
  let hold = kind == Kind::Escort || rng.gen_bool(HOLD_SHARE);
  let fleets = [
    (Team::Blue, Vec3::new(0.0, 0.0, 0.0), Vec3::new(closing, 0.0, 0.0), false),
    (Team::Red, Vec3::new(apart, 0.0, 0.0), Vec3::new(0.0, 0.0, 0.0), hold),
  ];
  // An escort fight's wings, by number, have the same crew skill on both sides.
  let mut wing_skills: HashMap<usize, u8> = HashMap::new();
  for ((team, centre, velocity, hold), side) in fleets.into_iter().zip(sides) {
    // Every other squadron or wing has a crew skill of its own.
    let mut skills: HashMap<&str, u8> = HashMap::new();
    let ships = side.iter().filter(|(design, _)| design.displacement >= 100).count();
    for (n, (base, squadron)) in side.iter().enumerate() {
      let design = Arc::new(vary(base, &mut rng));
      let skill = if kind == Kind::Escort && n >= ships {
        *wing_skills.entry((n - ships) / WING).or_insert_with(|| rng.gen_range(1..=3))
      } else {
        *skills.entry(squadron).or_insert_with(|| rng.gen_range(1..=3))
      };
      let name = format!("{team:?} {}", n + 1);
      let at = centre + scatter(&mut rng, SKIRMISH_SPREAD);
      world.add_ship(name.clone(), at, velocity, &design, Some(crew_at(&design, skill)), None);
      let ship = world.ships.get_mut(&name).unwrap();
      ship.team = Some(team);
      ship.squadron = Some(squadron.clone());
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
  match kind {
    Kind::Skirmish => {
      skirmish(seed, designs, &mut world);
      return world;
    }
    Kind::Battle => {
      battle(seed, designs, &mut world);
      return world;
    }
    Kind::Dogfight | Kind::Escort | Kind::Strike => {
      fighter_fight(kind, seed, designs, &mut world);
      return world;
    }
    Kind::Capital | Kind::Carrier | Kind::Fleet => {}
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
  let tons = |name: &str| design(name).displacement;
  let drawn = draw_pair(kind, &mut rng, &tons);
  for (fleet, drawn) in fleets.iter().zip(drawn) {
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
      let ship = world.ships.get_mut(&name).unwrap();
      ship.team = Some(fleet.team);
      ship.squadron = Some(squadron.clone());
      if fleet.hold {
        ship.goal = Some(Goal::Hold);
        ship.post = Some(Post::At([fleet.centre.x, fleet.centre.y, fleet.centre.z]));
      }
      names.push(name);
    }
    for (carrier, craft_design, count) in &drawn.aboard {
      let template = design(craft_design);
      let carrier_name = &names[*carrier];
      for k in 0..*count {
        let name = format!("{carrier_name} Wing {}-{:02}", k / 20 + 1, k % 20 + 1);
        let at = world.ships[carrier_name].get_position();
        world.add_ship(name.clone(), at, fleet.velocity, &template, Some(trained_crew(&template)), None);
        {
          let craft = world.ships.get_mut(&name).unwrap();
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

  pub(super) fn designs() -> Arc<HashMap<String, Arc<ShipDesignTemplate>>> {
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

  /// Adding a design with special munitions leaves every pool as it was.
  #[test]
  fn special_munitions_stay_out_of_the_pools() {
    let designs = designs();
    let mut armed_specially = ShipDesignTemplate::clone(&skirmishers(&designs)[0]);
    armed_specially.name = "A Special".to_string();
    armed_specially.magazine.ion_missiles = 12;
    assert!(carries_special_munitions(&armed_specially));
    let mut with_her = HashMap::clone(&designs);
    with_her.insert(armed_specially.name.clone(), Arc::new(armed_specially));
    let pool = |designs: &HashMap<String, Arc<ShipDesignTemplate>>| -> Vec<String> {
      designs_where(designs, |_| true)
        .iter()
        .map(|design| design.name.clone())
        .collect()
    };
    assert_eq!(pool(&with_her), pool(&designs));
    assert!(!pool(&designs).contains(&"Corsair - Nishemani (Ion Refit)".to_string()));
  }

  #[test]
  fn entries_parse() {
    assert_eq!(Kind::parse_entry("gen:carrier:7"), Some((Kind::Carrier, 7)));
    assert_eq!(Kind::parse_entry("gen:capital"), Some((Kind::Capital, 0)));
    assert_eq!(Kind::parse_entry("gen:carrier:x"), None);
    assert_eq!(Kind::parse_entry("Thebus.json"), None);
    assert_eq!(Kind::parse_entry("gen:skirmish@12"), Some((Kind::Skirmish, 12)));
    assert_eq!(Kind::parse_entry("gen:skirmish+world@12"), Some((Kind::Skirmish, 12)));
    assert!(fixed("gen:skirmish@12") && fixed("gen:battle+world@3"));
    assert!(!fixed("gen:skirmish:12") && !fixed("Thebus.json"));
    assert!(beside_a_world("gen:skirmish+world@12"));
  }

  #[test]
  fn names_parse() {
    assert_eq!(Kind::parse("gen:carrier"), Some(Kind::Carrier));
    assert_eq!(Kind::parse("gen:fleet"), Some(Kind::Fleet));
    assert_eq!(Kind::parse("gen:capital"), Some(Kind::Capital));
    assert_eq!(Kind::parse("gen:battle"), Some(Kind::Battle));
    assert_eq!(Kind::parse("gen:dogfight"), Some(Kind::Dogfight));
    assert_eq!(Kind::parse("gen:escort"), Some(Kind::Escort));
    assert_eq!(Kind::parse("gen:strike"), Some(Kind::Strike));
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
        .filter(|ship| ship.team == Some(Team::Blue))
        .map(callisto::entity::Entity::get_position)
        .collect();
      let red: Vec<Vec3> = world
        .ships
        .values()
        .filter(|ship| ship.team == Some(Team::Red))
        .map(callisto::entity::Entity::get_position)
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
    let mut small_craft = false;
    for seed in 0..200 {
      let world = generate(Kind::Skirmish, seed, &designs);
      let sides = ai_ships::harness::sides(&world);
      assert_eq!(sides.len(), 2, "{seed}");
      for ships in sides.values() {
        assert!((1..=SKIRMISH_SIDE).contains(&ships.len()), "{seed}: {} ships", ships.len());
      }
      for ship in world.ships.values() {
        assert!(
          ship.design.displacement <= SKIRMISH_TONS,
          "{seed}: {} at {} tons",
          ship.design.name,
          ship.design.displacement
        );
        small_craft |= ship.design.displacement < 100;
        assert!(!ship.design.weapons.is_empty(), "{seed}: {} is unarmed", ship.design.name);
        assert!(
          has_role(&ship.design, &SKIRMISH_ROLES) && !UNREFITTED.contains(&ship.design.name.as_str()),
          "{seed}: {} is not built to fight",
          ship.design.name
        );
        seen.insert(ship.design.name.clone());
      }
      let at = |team| -> Vec<Vec3> {
        world
          .ships
          .values()
          .filter(|ship| ship.team == Some(team))
          .map(callisto::entity::Entity::get_position)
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
    assert!(small_craft, "no small craft in 200 skirmishes");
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

  /// A design is worth more for more guns, more armour or more Evade, and
  /// the same design as a craft is worth more for being hard to hit.
  #[test]
  fn worth_follows_what_a_design_can_do() {
    let designs = designs();
    let rating = Rating::new(&designs);
    let base = (*designs["Free Trader"]).clone();
    let worth = rating.of(&base);
    let mut armed = base.clone();
    armed.weapons.extend(base.weapons.iter().cloned());
    let mut armoured = base.clone();
    armoured.armor += 6;
    let mut evasive = base.clone();
    evasive.software.retain(|software| software.kind != SoftwareKind::Evade);
    evasive.software.push(Software::new(SoftwareKind::Evade, 2));
    let mut small = base.clone();
    small.displacement = 10;
    for (what, design) in [
      ("guns", armed),
      ("armour", armoured),
      ("evade", evasive),
      ("size", small),
    ] {
      assert!(
        rating.of(&design) > worth * 1.1,
        "{what}: {} against {worth}",
        rating.of(&design)
      );
    }
    let unarmed = ShipDesignTemplate {
      weapons: vec![],
      ..base
    };
    assert!(rating.of(&unarmed) <= 1.0, "no guns, no worth");
  }

  /// A side buys to its budget: near it when the designs allow, never more
  /// ships than it may field, and always at least one.
  #[test]
  fn a_side_buys_to_about_its_budget() {
    let designs = designs();
    let pool = skirmishers(&designs);
    let rating = Rating::new(&designs);
    let mut rng = SmallRng::seed_from_u64(3);
    for budget in [40.0, 150.0, 600.0, 3_000.0] {
      for _ in 0..200 {
        let side = buy(&mut rng, &pool, budget, SKIRMISH_SIDE, &rating);
        let spent: f64 = side.iter().map(|design| rating.of(design)).sum();
        assert!((1..=SKIRMISH_SIDE).contains(&side.len()), "{} ships for {budget}", side.len());
        assert!((0.4..=2.0).contains(&(spent / budget)), "spent {spent} of {budget}");
      }
    }
  }

  /// A dogfight is craft with at most one ship a side, an escort fight ships
  /// with craft where Red defends with half Blue's craft, a strike all craft
  /// against all ships; each within the network's slots, the sides near enough
  /// even.
  #[test]
  fn fighter_fights_are_mostly_craft_ships_with_craft_or_craft_against_ships() {
    let designs = designs();
    let side_of = |world: &Entities, team: Team| -> Vec<callisto::ship::Ship> {
      world.ships.values().filter(|&ship| ship.team == Some(team)).cloned().collect()
    };
    let craft = |ships: &[callisto::ship::Ship]| ships.iter().filter(|ship| ship.design.displacement < 100).count();
    let rating = Rating::new(&designs);
    let mut most_craft = 0;
    for kind in [Kind::Dogfight, Kind::Escort, Kind::Strike] {
      assert!(kind.redrawn());
      let mut prices = Vec::new();
      for seed in 0..100 {
        let world = generate(kind, seed, &designs);
        let sides = [side_of(&world, Team::Blue), side_of(&world, Team::Red)];
        for ships in &sides {
          assert!(
            !ships.is_empty() && ships.len() <= MAX_SIDE,
            "{kind:?} {seed}: {} ships",
            ships.len()
          );
          assert!(ships.iter().all(|ship| ship.squadron.is_some()));
          assert!(ships.iter().all(|ship| ship.design.displacement <= SKIRMISH_TONS));
          let (small, all) = (craft(ships), ships.len());
          match kind {
            Kind::Dogfight => assert!(small >= 1 && all - small <= 1, "{seed}: {small} craft of {all}"),
            Kind::Escort => assert!(small >= 1 && small < all, "{seed}: {small} craft of {all}"),
            _ => assert!(small == 0 || small == all, "{seed}: {small} craft of {all}"),
          }
          prices.push(ships.iter().map(|ship| rating.of(&ship.design)).sum::<f64>());
        }
        if kind == Kind::Strike {
          let fighters = sides.iter().filter(|ships| craft(ships) == ships.len()).count();
          assert_eq!(fighters, 1, "{seed}: one side all craft, the other all ships");
        }
        if kind == Kind::Escort {
          let [attacker, defender] = &sides;
          assert_eq!(
            craft(defender),
            craft(attacker).div_ceil(2),
            "{seed}: half the attacker's craft"
          );
          assert!(craft(attacker) <= SUPPORT, "{seed}: {} craft", craft(attacker));
          assert!(
            sides.iter().all(|ships| ships.len() - craft(ships) <= ESCORT_SHIPS),
            "{seed}: a few ships a side"
          );
          assert!(attacker.iter().all(|ship| ship.goal.is_none()), "{seed}: Blue attacks");
          assert!(
            defender.iter().all(|ship| ship.goal == Some(Goal::Hold) && ship.post.is_some()),
            "{seed}: Red defends"
          );
          let wing_skills = |ships: &[callisto::ship::Ship]| -> std::collections::BTreeMap<String, u8> {
            ships
              .iter()
              .filter(|ship| ship.design.displacement < 100)
              .filter_map(|ship| {
                let wing = ship.squadron.as_deref()?.split_once(' ')?.1;
                Some((wing.to_string(), ship.get_crew().get_pilot()))
              })
              .collect()
          };
          let attacking = wing_skills(attacker);
          assert!(
            wing_skills(defender)
              .iter()
              .all(|(wing, skill)| attacking.get(wing) == Some(skill)),
            "{seed}: the same crews in the same wings"
          );
          most_craft = most_craft.max(craft(attacker));
        }
        let again = generate(kind, seed, &designs);
        assert_eq!(again.ships.len(), world.ships.len());
      }
      // Bought to about one budget: the sides' worth is near each other's.
      let ratios: Vec<f64> = prices.chunks(2).map(|pair| (pair[1] / pair[0]).ln().abs()).collect();
      let even = ratios.iter().filter(|ratio| **ratio < 0.7).count();
      assert!(even >= 80, "{kind:?}: only {even} of 100 fights within a factor of two");
    }
    assert!(
      (15..=SUPPORT).contains(&most_craft),
      "the biggest escort wings: {most_craft} craft"
    );
  }

  /// A fleet action is capitals, a screen and craft, in squadrons, within the
  /// network's slots, the sides near enough even, and never the same twice.
  #[test]
  fn a_fleet_action_is_a_line_a_screen_and_craft_in_squadrons() {
    let designs = designs();
    let mut line_ups = std::collections::HashSet::new();
    let (mut with_craft, mut with_train, mut holds) = (0, 0, 0);
    for seed in 0..100 {
      let world = generate(Kind::Battle, seed, &designs);
      let mut line_up = Vec::new();
      let mut prices = Vec::new();
      for team in [Team::Blue, Team::Red] {
        let ships: Vec<_> = world.ships.values().filter(|&ship| ship.team == Some(team)).cloned().collect();
        let aboard: usize = ships.iter().map(|ship| ship.embarked.len()).sum();
        assert!(ships.len() + aboard <= MAX_SIDE, "{seed}: {} ships", ships.len() + aboard);
        let capitals = ships.iter().filter(|ship| ship.design.displacement >= CAPITAL_TONS).count();
        assert!((1..=LINE).contains(&capitals), "{seed}: {capitals} capitals");
        let screen = ships
          .iter()
          .filter(|ship| {
            ship
              .squadron
              .as_deref()
              .is_some_and(|s| s.ends_with("Screen") || s.ends_with("Van"))
          })
          .count();
        assert!((SCREEN.0..=SCREEN.1).contains(&screen), "{seed}: {screen} escorts");
        assert!(
          ships.iter().all(|ship| ship.squadron.is_some()),
          "{seed}: a ship in no squadron"
        );
        for carrier in ships.iter().filter(|ship| !ship.embarked.is_empty()) {
          assert!(carrier
            .embarked
            .iter()
            .all(|craft| craft.team == Some(team) && craft.squadron.is_some()));
          assert!(carrier.embarked.iter().all(|craft| craft.design.displacement < 100));
        }
        with_craft += usize::from(aboard > 0);
        with_train += usize::from(
          ships
            .iter()
            .any(|ship| ship.squadron.as_deref().is_some_and(|s| s.ends_with("Train"))),
        );
        holds += usize::from(ships.iter().any(|ship| ship.goal == Some(Goal::Hold)));
        prices.push(ships.iter().map(|ship| price(&ship.design)).sum::<f64>());
        let mut names: Vec<String> = ships.iter().map(|ship| ship.design.name.clone()).collect();
        names.sort_unstable();
        line_up.push(names);
      }
      assert!((0.25..=4.0).contains(&(prices[0] / prices[1])), "{seed}: {prices:?}");
      line_ups.insert(line_up);
    }
    assert!(line_ups.len() >= 95, "only {} different fights in 100", line_ups.len());
    assert!(
      with_craft > 40 && with_train > 40,
      "{with_craft} sides with craft, {with_train} with a train"
    );
    assert!(holds > 10 && holds < 50, "{holds} of 100 held");
    let again = generate(Kind::Battle, 7, &designs);
    let once = generate(Kind::Battle, 7, &designs);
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
      let ships: Vec<_> = world.ships.values().collect();
      assert!(ships.iter().all(|ship| ship.embarked.is_empty()), "{seed}");
      assert!(
        ships
          .iter()
          .any(|ship| ship.team == Some(Team::Blue) && CAPITALS.contains(&ship.design.name.as_str())),
        "{seed}: Blue has a capital"
      );
      assert!(
        ships
          .iter()
          .any(|ship| ship.team == Some(Team::Red) && CAPITALS.contains(&ship.design.name.as_str())),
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

  /// Capital, carrier and fleet fights are matched place by place: as many
  /// ships a side, each about the tonnage of the ship facing it, and as many
  /// craft aboard.
  #[test]
  fn capital_fights_match_the_sides_ship_for_ship() {
    let designs = designs();
    for kind in [Kind::Capital, Kind::Carrier, Kind::Fleet] {
      for seed in 0..20 {
        let world = generate(kind, seed, &designs);
        let side = |team: Team| {
          let mut ships: Vec<(String, u32, usize)> = world
            .ships
            .values()
            .filter(|ship| ship.team == Some(team) && ship.design.displacement >= 100)
            .map(|ship| {
              let place = ship.get_name().split_once(' ').map_or("", |(_, place)| place).to_string();
              (place, ship.design.displacement, ship.embarked.len())
            })
            .collect();
          ships.sort();
          ships
        };
        let (blue, red) = (side(Team::Blue), side(Team::Red));
        assert_eq!(blue.len(), red.len(), "{kind:?} {seed}: {blue:?} against {red:?}");
        for ((place, blue_tons, blue_aboard), (red_place, red_tons, red_aboard)) in blue.iter().zip(&red) {
          assert_eq!(place, red_place, "{kind:?} {seed}");
          let ratio = f64::from(*blue_tons) / f64::from(*red_tons);
          assert!(
            ratio.ln().abs() <= MATCHED_TONS.ln() + 1e-9,
            "{kind:?} {seed} {place}: {blue_tons} tons against {red_tons}"
          );
          assert_eq!(blue_aboard, red_aboard, "{kind:?} {seed} {place}: craft aboard");
        }
      }
    }
  }

  /// The pilot of a one-seat fighter does the shooting, at the crew's skill;
  /// a second seat is a gunner's.
  #[test]
  fn a_one_seat_fighter_has_no_gunner() {
    let designs = designs();
    let one_seat = crew_at(&designs["Light Fighter"], 2);
    assert_eq!((one_seat.get_pilot_gunnery(), one_seat.has_gunner(0)), (2, false));
    let two_seats = crew_at(&designs["Heavy Fighter"], 2);
    assert_eq!((two_seats.get_pilot_gunnery(), two_seats.has_gunner(0)), (0, true));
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
