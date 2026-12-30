//! A round's results added up.
//!
//! A fight between two fleets puts hundreds of lines in a round's results,
//! and what a player needs from them first is short: what was lost and to
//! whom, who is hurt and how badly, and how each side's fire went. Each ship
//! notes what was done to her as it happens (`Ship::taken`); this reads those
//! notes against the ships as the round began.

use std::collections::{BTreeMap, HashSet};

use crate::entity::{Entities, Entity, Launcher};
use crate::payloads::{Damaged, Loss, MissileFire, RoundSummary, ShipRef, SideFire};
use crate::ship::{Ship, Taken, Team};

/// The round just played, from `snapshot` (the ships as it began) and
/// `entities` (the world after it, with this round's `wrecks` and `jumped`).
#[must_use]
pub fn round_summary(snapshot: &BTreeMap<String, Ship>, entities: &Entities) -> RoundSummary {
  // Every ship that came through the round: those in play, those that jumped
  // out, and the craft aboard either, some of which landed this round.
  let survivors = entities
    .ships
    .values()
    .chain(&entities.jumped)
    .flat_map(|ship| std::iter::once(ship).chain(&ship.embarked))
    .collect::<Vec<_>>();
  let wrecked = entities
    .wrecks
    .iter()
    .flat_map(|wreck| std::iter::once(wreck).chain(&wreck.embarked))
    .collect::<Vec<_>>();

  let roster = Roster {
    snapshot,
    launchers: &entities.launchers,
  };
  let losses = losses(roster, &entities.wrecks, &survivors, &wrecked);
  let (fire, missiles) = fire(roster, survivors.iter().chain(&wrecked).copied(), &losses);
  RoundSummary {
    damaged: damaged(roster, &survivors),
    losses,
    fire,
    missiles,
  }
}

/// The ships a round's notes can name.
#[derive(Clone, Copy)]
struct Roster<'a> {
  /// The ships as the round began.
  snapshot: &'a BTreeMap<String, Ship>,
  /// The ships that have launched missiles, some of which may have been gone
  /// before the round began with their missiles still flying.
  launchers: &'a BTreeMap<String, Launcher>,
}

impl Roster<'_> {
  /// The side a ship was on as the round began, or when she left play.
  ///
  /// # Arguments
  /// * `name` - The ship's name.
  ///
  /// # Returns
  /// Her side, or `None` for a ship on no side or not known.
  fn team(self, name: &str) -> Option<Team> {
    match self.snapshot.get(name) {
      Some(ship) => ship.team,
      None => self.launchers.get(name).and_then(|launcher| launcher.team),
    }
  }

  /// A ship as the summary names her, with her side.
  ///
  /// # Arguments
  /// * `name` - The ship's name.
  ///
  /// # Returns
  /// Her name and side.
  fn named(self, name: &str) -> ShipRef {
    ShipRef {
      name: name.to_string(),
      team: self.team(name),
    }
  }
}

/// Whoever hit a ship this round, most hull first, criticals breaking a tie,
/// and then the name, so the same round always reads the same.
///
/// # Arguments
/// * `roster` - The ships it can name, for the attackers' sides.
/// * `ship` - The ship that was hit.
///
/// # Returns
/// The attackers that hit her, or nothing if none did.
fn ranked(roster: Roster<'_>, ship: &Ship) -> Vec<ShipRef> {
  let mut by = ship.taken.iter().filter(|(_, taken)| taken.hits > 0).collect::<Vec<_>>();
  by.sort_by(|(a_name, a), (b_name, b)| {
    (b.hull, b.criticals)
      .cmp(&(a.hull, a.criticals))
      .then_with(|| a_name.cmp(b_name))
  });
  by.into_iter().map(|(name, _)| roster.named(name)).collect()
}

/// The ships and craft lost this round.
///
/// # Arguments
/// * `roster` - The ships it can name.
/// * `wrecks` - The ships destroyed.
/// * `survivors` - The ships that came through it, and the craft aboard them.
/// * `wrecked` - The ships destroyed, and the craft aboard them.
///
/// # Returns
/// The losses, by name.
fn losses(roster: Roster<'_>, wrecks: &[Ship], survivors: &[&Ship], wrecked: &[&Ship]) -> Vec<Loss> {
  let mut losses = Vec::new();
  for wreck in wrecks {
    let by = ranked(roster, wreck).into_iter().next();
    losses.extend(wreck.embarked.iter().map(|craft| lost_aboard(craft, wreck, by.clone())));
    losses.push(Loss {
      ship: roster.named(wreck.get_name()),
      by,
      aboard: None,
      squadron: wreck.squadron.clone(),
      tons: wreck.design.displacement,
    });
  }
  // A hit on a hangar destroys craft without destroying their carrier: they
  // were in her berths as the round began, and now they are nowhere.
  let accounted = survivors
    .iter()
    .chain(wrecked)
    .map(|ship| ship.get_name())
    .collect::<HashSet<_>>();
  for carrier in survivors.iter().chain(wrecked) {
    let Some(before) = roster.snapshot.get(carrier.get_name()) else {
      continue;
    };
    let by = ranked(roster, carrier).into_iter().next();
    losses.extend(
      before
        .embarked
        .iter()
        .filter(|craft| !accounted.contains(craft.get_name()))
        .map(|craft| lost_aboard(craft, before, by.clone())),
    );
  }
  losses.sort_by(|a, b| a.ship.name.cmp(&b.ship.name));
  losses
}

/// The ships that lost hull or took criticals this round and came through it.
///
/// # Arguments
/// * `roster` - The ships it can name.
/// * `survivors` - The ships that came through it, and the craft aboard them.
///
/// # Returns
/// The ships hurt, the worst first: by the share of her hull each lost.
fn damaged(roster: Roster<'_>, survivors: &[&Ship]) -> Vec<Damaged> {
  let mut damaged = survivors
    .iter()
    .filter_map(|ship| {
      let before = roster.snapshot.get(ship.get_name())?;
      let hull = ship.get_current_hull_points();
      let hull_lost = before.get_current_hull_points().saturating_sub(hull);
      let criticals = ship.taken.values().map(|taken| taken.criticals).sum();
      (hull_lost > 0 || criticals > 0).then(|| Damaged {
        ship: roster.named(ship.get_name()),
        hull_lost,
        hull,
        max_hull: ship.get_max_hull_points(),
        criticals,
        by: ranked(roster, ship),
        squadron: ship.squadron.clone(),
        tons: ship.design.displacement,
      })
    })
    .collect::<Vec<_>>();
  // The worst hurt first: the share of her hull each lost this round.
  damaged.sort_by(|a, b| {
    (u64::from(b.hull_lost) * u64::from(a.max_hull.max(1)))
      .cmp(&(u64::from(a.hull_lost) * u64::from(b.max_hull.max(1))))
      .then_with(|| b.criticals.cmp(&a.criticals))
      .then_with(|| a.ship.name.cmp(&b.ship.name))
  });
  damaged
}

/// Each side's fire this round, and the missiles that make up part of it.
/// Every note on every ship, live or lost, is one attacker's fire at her.
///
/// # Arguments
/// * `roster` - The ships it can name.
/// * `ships` - Every ship that may have been fired on, live or lost.
/// * `losses` - The round's losses, for the kills.
///
/// # Returns
/// The fire of each side that attacked, and the missiles launched, jammed or
/// landed.
fn fire<'a>(
  roster: Roster<'_>, ships: impl Iterator<Item = &'a Ship>, losses: &[Loss],
) -> (Vec<SideFire>, Vec<MissileFire>) {
  let mut fire: Vec<SideFire> = Vec::new();
  let mut missiles = Vec::new();
  let notes = ships.flat_map(|ship| ship.taken.iter().map(move |(attacker, taken)| (ship, attacker, taken)));
  for (target, attacker, taken) in notes {
    let Taken {
      attacks,
      hits,
      hull,
      criticals,
      intercepted,
      missiles: tallies,
    } = taken;
    missiles.extend(tallies.iter().map(|tally| MissileFire {
      by: roster.named(attacker),
      at: roster.named(target.get_name()),
      kind: tally.kind,
      warhead: tally.warhead,
      rounds_ago: tally.rounds_ago,
      launched: tally.launched,
      jammed: tally.jammed,
      hits: tally.hits,
    }));
    // Missiles still on their way, or jammed, are no attack yet.
    if *attacks == 0 && *intercepted == 0 {
      continue;
    }
    let side = side_of(&mut fire, roster.team(attacker));
    side.attacks += attacks;
    side.hits += hits;
    side.hull += hull;
    side.criticals += criticals;
    side.intercepted += intercepted;
  }
  for loss in losses.iter().filter(|loss| loss.aboard.is_none()) {
    if let Some(by) = &loss.by {
      side_of(&mut fire, by.team).kills += 1;
    }
  }
  fire.sort_by_key(|side| side.team.map(|team| format!("{team:?}")));
  (fire, missiles)
}

/// The loss of a craft in her carrier's berth.
///
/// # Arguments
/// * `craft` - The craft lost.
/// * `carrier` - The ship she was aboard.
/// * `by` - Who took the most hull off the carrier this round, if anyone did.
///
/// # Returns
/// The craft's line in the summary's losses.
fn lost_aboard(craft: &Ship, carrier: &Ship, by: Option<ShipRef>) -> Loss {
  Loss {
    ship: ShipRef {
      name: craft.get_name().to_string(),
      team: craft.team.or(carrier.team),
    },
    by,
    aboard: Some(carrier.get_name().to_string()),
    squadron: craft.squadron.clone(),
    tons: craft.design.displacement,
  }
}

/// A side's line in `fire`, added when it has none yet.
fn side_of(fire: &mut Vec<SideFire>, team: Option<Team>) -> &mut SideFire {
  let index = fire.iter().position(|side| side.team == team).unwrap_or_else(|| {
    fire.push(SideFire {
      team,
      ..SideFire::default()
    });
    fire.len() - 1
  });
  &mut fire[index]
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::action::BoostMap;
  use crate::combat::{attack, HitMods};
  use crate::entity::Vec3;
  use crate::ship::{ShipDesignTemplate, Weapon, WeaponMount, WeaponType};
  use cgmath::Zero;
  use rand::rngs::StdRng;
  use rand::SeedableRng;
  use std::sync::Arc;

  fn ship(name: &str, team: Team, hull: u32) -> Ship {
    let design = Arc::new(ShipDesignTemplate {
      name: "Design".to_string(),
      weapons: vec![Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 1)],
      hull,
      displacement: 400,
      ..ShipDesignTemplate::default()
    });
    let mut ship = Ship::new(name.to_string(), Vec3::zero(), Vec3::zero(), &design, None, None);
    ship.team = Some(team);
    ship
  }

  /// Every attack that rolls is noted on the ship it was at, and every hit
  /// with the hull she lost to it.
  #[test]
  fn attacks_are_noted_on_the_ship_they_were_at() {
    let attacker = ship("Hunter", Team::Blue, 200);
    let mut defender = ship("Prey", Team::Red, 1_000);
    defender.set_position(Vec3::new(1_000.0, 0.0, 0.0));
    let weapon = Weapon::uniform(WeaponType::Beam, WeaponMount::Turret, 1);
    let mut rng = StdRng::seed_from_u64(3);
    for _ in 0..30 {
      attack(
        HitMods::default(),
        0,
        &attacker,
        &mut defender,
        &weapon.firing_default().unwrap(),
        None,
        &BoostMap::default(),
        &mut rng,
      );
    }
    let taken = &defender.taken["Hunter"];
    assert_eq!(taken.attacks, 30);
    assert!(taken.hits > 0 && taken.hits < 30, "{taken:?}");
    assert_eq!(taken.hull, 1_000 - defender.get_current_hull_points());
  }

  /// A round adds up to who was lost and to whom (a carrier's craft going
  /// with her), who was hurt, and each side's fire.
  #[test]
  fn a_round_adds_up() {
    let hunter = ship("Hunter", Team::Blue, 200);
    let mut prey = ship("Prey", Team::Red, 100);
    let mut carrier = ship("Carrier", Team::Red, 100);
    carrier.embarked.push(ship("Fighter", Team::Red, 4));
    let snapshot: BTreeMap<String, Ship> = [&hunter, &prey, &carrier]
      .into_iter()
      .map(|ship| (ship.get_name().to_string(), ship.clone()))
      .collect();

    prey.set_hull_points(70);
    prey.taken.insert(
      "Hunter".to_string(),
      Taken {
        attacks: 4,
        hits: 2,
        hull: 30,
        criticals: 1,
        intercepted: 3,
        missiles: vec![],
      },
    );
    carrier.set_hull_points(0);
    for (by, hull) in [("Hunter", 80), ("Prey", 20)] {
      carrier.taken.insert(
        by.to_string(),
        Taken {
          attacks: 1,
          hits: 1,
          hull,
          ..Taken::default()
        },
      );
    }
    let mut entities = Entities::new();
    for ship in [hunter, prey] {
      entities.ships.insert(ship.get_name().to_string(), ship);
    }
    entities.wrecks.push(carrier);

    let summary = round_summary(&snapshot, &entities);
    let lost = summary
      .losses
      .iter()
      .map(|loss| (loss.ship.name.as_str(), loss.aboard.as_deref()))
      .collect::<Vec<_>>();
    assert_eq!(lost, vec![("Carrier", None), ("Fighter", Some("Carrier"))]);
    assert!(summary
      .losses
      .iter()
      .all(|loss| loss.by.as_ref().map(|by| by.name.as_str()) == Some("Hunter")));

    assert_eq!(summary.damaged.len(), 1);
    let hurt = &summary.damaged[0];
    assert_eq!(
      (hurt.ship.name.as_str(), hurt.hull_lost, hurt.hull, hurt.criticals),
      ("Prey", 30, 70, 1)
    );
    assert_eq!(hurt.by.iter().map(|by| by.name.as_str()).collect::<Vec<_>>(), vec!["Hunter"]);

    let blue = summary.fire.iter().find(|side| side.team == Some(Team::Blue)).unwrap();
    assert_eq!(
      (blue.attacks, blue.hits, blue.hull, blue.criticals, blue.intercepted, blue.kills),
      (5, 3, 110, 1, 3, 1)
    );
    let red = summary.fire.iter().find(|side| side.team == Some(Team::Red)).unwrap();
    assert_eq!((red.attacks, red.hits, red.hull, red.kills), (1, 1, 20, 0));
  }

  /// A ship hit and then gone from play some other way than by being shot to
  /// pieces is still in the summary: one that jumped out, one that landed on a
  /// carrier, and a craft lost to a hit on the hangar she was in.
  #[test]
  fn ships_that_leave_play_are_still_added_up() {
    let hit = |ship: &mut Ship| {
      ship.set_hull_points(70);
      ship.note_attack("Hunter");
      ship.note_hit("Hunter", 30, 0);
    };
    let hunter = ship("Hunter", Team::Blue, 200);
    let mut runner = ship("Runner", Team::Red, 100);
    let mut lander = ship("Lander", Team::Red, 100);
    let mut carrier = ship("Carrier", Team::Red, 100);
    carrier.embarked.push(ship("Berthed", Team::Red, 4));
    let snapshot: BTreeMap<String, Ship> = [&hunter, &runner, &lander, &carrier]
      .into_iter()
      .map(|ship| (ship.get_name().to_string(), ship.clone()))
      .collect();

    hit(&mut runner);
    hit(&mut lander);
    hit(&mut carrier);
    carrier.embarked = vec![lander];
    let mut entities = Entities::new();
    for ship in [hunter, carrier] {
      entities.ships.insert(ship.get_name().to_string(), ship);
    }
    entities.jumped.push(runner);

    let summary = round_summary(&snapshot, &entities);
    let hurt = summary.damaged.iter().map(|hurt| hurt.ship.name.as_str()).collect::<Vec<_>>();
    assert_eq!(hurt, vec!["Carrier", "Lander", "Runner"]);
    assert_eq!((summary.fire[0].hits, summary.fire[0].hull), (3, 90));
    let lost = &summary.losses;
    assert_eq!(lost.len(), 1);
    assert_eq!(
      (lost[0].ship.name.as_str(), lost[0].aboard.as_deref()),
      ("Berthed", Some("Carrier"))
    );
    assert_eq!(lost[0].by.as_ref().map(|by| by.name.as_str()), Some("Hunter"));
  }

  /// A round in which missiles were only launched or jammed has no attacks,
  /// but its summary still has the missiles.
  #[test]
  fn missiles_that_have_not_landed_are_not_attacks() {
    let hunter = ship("Hunter", Team::Blue, 200);
    let mut prey = ship("Prey", Team::Red, 100);
    prey
      .missile_tally("Hunter", WeaponType::Missile, crate::warhead::Warhead::Standard, 0)
      .launched += 2;
    prey
      .missile_tally("Hunter", WeaponType::Missile, crate::warhead::Warhead::Standard, 0)
      .jammed += 1;
    let mut entities = Entities::new();
    for ship in [hunter, prey] {
      entities.ships.insert(ship.get_name().to_string(), ship);
    }
    let summary = round_summary(&entities.ships.clone(), &entities);
    assert!(summary.fire.is_empty() && summary.damaged.is_empty());
    assert!(!summary.is_empty(), "so it is sent");
    let [missiles] = summary.missiles.as_slice() else {
      panic!("one line: {:?}", summary.missiles);
    };
    assert_eq!((missiles.by.name.as_str(), missiles.at.name.as_str()), ("Hunter", "Prey"));
    assert_eq!((missiles.launched, missiles.jammed, missiles.hits), (2, 1, 0));
  }
}
