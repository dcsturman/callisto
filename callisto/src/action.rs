// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::wildcard_enum_match_arm, clippy::redundant_clone)]

use std::collections::{BTreeMap, HashMap, HashSet};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::combat::roll_dice;
use crate::debug;
use crate::entity::Entities;
use crate::limits::{MAX_SHIPS_ORDERED, MAX_SHIP_ACTIONS};
use crate::payloads::{CaptainActionMsg, CaptainActionResult, EffectMsg, MessageCategory};
use crate::ship::{PowerSystem, Ship, ShipSystem, WeaponType};
use crate::warhead::Warhead;

/// Identifies a specific queued action that a captain can boost. Mirrors the
/// shape of the underlying `ShipAction` for the kinds that are eligible to
/// receive a +1 die-roll bonus from leadership. Hash + Eq so the resolver can
/// pool boosts via a `HashSet`.
///
/// Jump is intentionally *not* a separate variant: as of the engineer-class
/// merge, Jump is one of the engineer actions and is boosted via
/// `BoostTarget::Engineer`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash, TS)]
pub enum BoostTarget {
  Fire {
    ship: String,
    weapon_id: usize,
  },
  PointDefense {
    ship: String,
    weapon_id: usize,
  },
  Sensor {
    ship: String,
    /// Which operator's check is being inspired.
    #[serde(default)]
    operator: usize,
  },
  /// A captain concentrating the sensop on finding one particular ship.
  ///
  /// Unlike the others this backs no queued action: detection happens every
  /// round for free whether anyone asks or not. What the captain buys is the
  /// sensop's attention on one check, so the target names the pair rather than
  /// just the ship, and it is live whenever there is something to find.
  Detection {
    ship: String,
    target: String,
  },
  Engineer {
    ship: String,
    /// Which engineer's check is being inspired.
    #[serde(default)]
    engineer: usize,
  },
  Evade {
    ship: String,
  },
  AssistGunner {
    ship: String,
  },
}

/// Pool of active boosts for the current resolution turn. Built by
/// [`Entities::resolve_leadership`] from queued `ShipAction::LeadershipCheck`s and
/// passed by reference into per-category resolvers. Multi-captain stacking
/// is intentionally NOT supported: duplicate targets collapse to a single +1.
pub type BoostMap = HashSet<BoostTarget>;

/// Returns the boost (`+1` if present, else `0`) a captain has put on the
/// detection check `observer` will make against `target` this round.
#[must_use]
pub fn boost_for_detection(map: &BoostMap, observer: &str, target: &str) -> i16 {
  i16::from(map.contains(&BoostTarget::Detection {
    ship: observer.to_string(),
    target: target.to_string(),
  }))
}

/// Returns the boost (`+1` if present, else `0`) for a sensor-class action on
/// `ship_name`. Helper used by the sensor / engineer / jump resolvers.
#[must_use]
pub fn boost_for_sensor(map: &BoostMap, ship_name: &str, operator: usize) -> i16 {
  i16::from(map.contains(&BoostTarget::Sensor {
    ship: ship_name.to_string(),
    operator,
  }))
}

#[must_use]
pub fn boost_for_engineer(map: &BoostMap, ship_name: &str, engineer: usize) -> i16 {
  i16::from(map.contains(&BoostTarget::Engineer {
    ship: ship_name.to_string(),
    engineer,
  }))
}

#[must_use]
pub fn boost_for_evade(map: &BoostMap, ship_name: &str) -> i16 {
  i16::from(map.contains(&BoostTarget::Evade {
    ship: ship_name.to_string(),
  }))
}

#[must_use]
pub fn boost_for_assist_gunner(map: &BoostMap, ship_name: &str) -> i16 {
  i16::from(map.contains(&BoostTarget::AssistGunner {
    ship: ship_name.to_string(),
  }))
}

#[must_use]
pub fn boost_for_fire(map: &BoostMap, ship_name: &str, weapon_id: usize) -> i16 {
  i16::from(map.contains(&BoostTarget::Fire {
    ship: ship_name.to_string(),
    weapon_id,
  }))
}

#[must_use]
pub fn boost_for_point_defense(map: &BoostMap, ship_name: &str, weapon_id: usize) -> i16 {
  i16::from(map.contains(&BoostTarget::PointDefense {
    ship: ship_name.to_string(),
    weapon_id,
  }))
}

/// How a boost reads in the results log: "the gunner on turret 2",
/// "the engineer", "the sensop searching for Raider".
///
/// Said here rather than in the client, which used to build this sentence
/// itself out of the wire form -- "Fire HMS Executor#0", which is a data
/// structure read aloud rather than something a captain would say.
#[must_use]
pub fn describe_boost(target: &BoostTarget) -> String {
  match target {
    BoostTarget::Fire { weapon_id, .. } => format!("the gunner on mount {}", weapon_id + 1),
    BoostTarget::PointDefense { weapon_id, .. } => format!("point defence on mount {}", weapon_id + 1),
    BoostTarget::Sensor { operator, .. } => {
      if *operator == 0 {
        "the sensor operator".to_string()
      } else {
        format!("sensor operator #{}", operator + 1)
      }
    }
    BoostTarget::Detection { target, .. } => format!("the search for {target}"),
    BoostTarget::Engineer { engineer, .. } => {
      if *engineer == 0 {
        "the engineer".to_string()
      } else {
        format!("engineer #{}", engineer + 1)
      }
    }
    BoostTarget::Evade { .. } => "the pilot's evasion".to_string(),
    BoostTarget::AssistGunner { .. } => "the pilot assisting the gunners".to_string(),
  }
}

/// Returns true if the boost target is "alive" — for action-based targets,
/// there is a matching queued action in `actions`; for pilot-state targets
/// (Evade / `AssistGunner`), the underlying ship state is set. Used by
/// [`Entities::resolve_leadership`] to drop boosts whose target is no longer applicable.
#[must_use]
pub fn boost_target_alive(target: &BoostTarget, actions: &ShipActionList, ships: &BTreeMap<String, Ship>) -> bool {
  match target {
    BoostTarget::Evade { ship } => {
      return ships.get(ship).is_some_and(|ship| ship.get_dodge_thrust() > 0);
    }
    BoostTarget::AssistGunner { ship } => {
      return ships.get(ship).is_some_and(Ship::get_assist_gunners);
    }
    // Backed by no action: live whenever there is still something to find.
    BoostTarget::Detection { ship, target } => {
      let (Some(observer), Some(quarry)) = (ships.get(ship), ships.get(target)) else {
        return false;
      };
      return !observer.detects(quarry);
    }
    _ => {}
  }

  for (ship_name, ship_actions) in actions {
    match target {
      // Handled above: it is backed by ship state, not by a queued action, so
      // scanning the action list for it would always come up empty.
      BoostTarget::Detection { .. } => return false,
      BoostTarget::Fire { ship, weapon_id } => {
        if ship_name == ship
          && ship_actions
            .iter()
            .any(|a| matches!(a, ShipAction::FireAction { weapon_id: w, .. } if w == weapon_id))
        {
          return true;
        }
      }
      BoostTarget::PointDefense { ship, weapon_id } => {
        if ship_name == ship
          && ship_actions
            .iter()
            .any(|a| matches!(a, ShipAction::PointDefenseAction { weapon_id: w, .. } if w == weapon_id))
        {
          return true;
        }
      }
      // A boost belongs to one person's check, so it is alive only while
      // that operator or engineer still has something queued.
      BoostTarget::Sensor { ship, operator } => {
        if ship_name == ship && ship_actions.iter().any(|action| sensor_operator_of(action) == Some(*operator)) {
          return true;
        }
      }
      BoostTarget::Engineer { ship, engineer } => {
        if ship_name == ship && ship_actions.iter().any(|action| engineer_of(action) == Some(*engineer)) {
          return true;
        }
      }
      // Handled above — pilot-state targets don't depend on the action queue.
      BoostTarget::Evade { .. } | BoostTarget::AssistGunner { .. } => {}
    }
  }
  false
}

/// Works out the leadership roll a captain made this round. Only what it
/// earned is kept on the ship, which is the roll plus the skill less 8.
///
/// # Arguments
/// * `ship` - The captain's ship.
///
/// # Returns
/// The total of the two dice, or `None` if the captain made no roll.
fn leadership_roll(ship: &Ship) -> Option<u8> {
  ship.has_leadership_rolled().then(|| {
    let leadership = i16::from(ship.get_crew().get_leadership());
    u8::try_from(ship.get_leadership_points() + 8 - leadership).unwrap_or(0)
  })
}

/// Reports a captain's leadership check, as the log reads it.
///
/// # Arguments
/// * `ship_name` - The captain's ship.
/// * `ship` - The same ship, for the roll, the skill and what they earned.
/// * `boosts` - The tasks inspired.
///
/// # Returns
/// The line for the round's results.
fn leadership_message(ship_name: &str, ship: &Ship, boosts: &[&BoostTarget]) -> EffectMsg {
  let spent = if boosts.is_empty() {
    "nothing to inspire".to_string()
  } else {
    boosts
      .iter()
      .map(|target| describe_boost(target))
      .collect::<Vec<_>>()
      .join(", ")
  };

  // A captain who never pressed the button is not a captain who failed.
  let Some(roll) = leadership_roll(ship) else {
    return EffectMsg::about(
      ship_name,
      MessageCategory::Leadership,
      format!("%s's captain made no leadership roll: {spent}."),
    );
  };

  let leadership = ship.get_crew().get_leadership();
  let points = ship.get_leadership_points();
  let content = if points > 0 {
    format!(
      "%s's captain inspires {points} task{}: {spent}.",
      if points == 1 { "" } else { "s" }
    )
  } else {
    "%s's captain inspires nothing this round.".to_string()
  };

  EffectMsg::outcome(ship_name, MessageCategory::Leadership, content, points > 0).rolled(format!(
    "roll {roll} leadership {leadership:+} = {} vs 8",
    i16::from(roll) + i16::from(leadership)
  ))
}

impl Entities {
  /// Makes a captain's leadership check, and keeps what it earned on the ship
  /// until the round has been played.
  ///
  /// The captain may ask for more boosts than the check earned. The first of
  /// them, in the order the captain gave them, are the ones that count: see
  /// [`Self::resolve_leadership`].
  ///
  /// # Arguments
  /// * `msg` - The captain's ship.
  /// * `rng` - The dice.
  ///
  /// # Returns
  /// The points the check earned, which are zero or less for a failed roll,
  /// and a description of the roll for the captain. A ship that isn't there
  /// earns no points, and the description says so.
  pub fn captain_action(&mut self, msg: &CaptainActionMsg, rng: &mut dyn RngCore) -> CaptainActionResult {
    let Some(ship) = self.ships.get_mut(&msg.ship_name) else {
      return CaptainActionResult {
        ship_name: msg.ship_name.clone(),
        points: 0,
        message: format!("Ship {} not found.", msg.ship_name),
      };
    };
    let leadership = i16::from(ship.get_crew().get_leadership());
    let roll = i16::from(roll_dice(2, rng));
    let points = roll + leadership - 8;
    ship.set_leadership_points(points);

    // Shown the way every other check is: roll, skill, total against 8, and
    // what it bought. The net alone would not tell a captain a bad roll from
    // a low skill.
    let check = format!(
      "leadership check with roll {roll} and skill {leadership:+} for a total of {} against 8",
      roll + leadership
    );
    let message = if points > 0 {
      format!(
        "Captain on {} {check}: can inspire {points} task{}.",
        msg.ship_name,
        if points == 1 { "" } else { "s" },
      )
    } else {
      format!("Captain on {} {check}: cannot boost tasks this turn.", msg.ship_name)
    };

    CaptainActionResult {
      ship_name: msg.ship_name.clone(),
      points,
      message,
    }
  }

  /// Works out which tasks the captains inspire this round. The checks were
  /// made by [`Self::captain_action`] before the round, and each captain
  /// inspires as many tasks as theirs earned.
  ///
  /// Two captains who inspire the same task give it one boost, not two.
  ///
  /// # Returns
  /// The tasks inspired, and a line for the results from every captain who
  /// made a check or asked for boosts.
  pub(crate) fn resolve_leadership(&self) -> (BoostMap, Vec<EffectMsg>) {
    let mut boost_map = BoostMap::default();
    let mut effects = Vec::new();
    let mut reported: HashSet<&str> = HashSet::new();
    for (ship_name, ship_actions) in &self.actions {
      let Some(ship) = self.ships.get(ship_name) else {
        continue;
      };
      for action in ship_actions {
        let ShipAction::LeadershipCheck { boosts } = action else {
          continue;
        };
        // No roll, or a failed one, earns no boosts.
        let earned = usize::try_from(ship.get_leadership_points()).unwrap_or(0);

        // The captain's own order is their priority. Repeats, and boosts whose
        // action is no longer queued, are skipped, not counted.
        let mut inspired: Vec<&BoostTarget> = Vec::new();
        for target in boosts {
          if inspired.len() >= earned {
            break;
          }
          if !inspired.contains(&target) && boost_target_alive(target, &self.actions, &self.ships) {
            inspired.push(target);
          }
        }
        effects.push(leadership_message(ship_name, ship, &inspired));
        reported.insert(ship_name);
        boost_map.extend(inspired.into_iter().cloned());
      }
    }

    // A captain who rolled but has nothing queued still gets a line. That is
    // every failed roll -- no points, so nothing to assign -- and a failure
    // matters as much as a success.
    effects.extend(
      self
        .ships
        .iter()
        .filter(|(name, ship)| ship.has_leadership_rolled() && !reported.contains(name.as_str()))
        .map(|(name, ship)| leadership_message(name, ship, &[])),
    );
    (boost_map, effects)
  }
}

/// Serde helper: a Fire Control allocation of zero is the usual case and
/// stays off the wire.
///
/// Takes a reference because that is the shape `skip_serializing_if` calls.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_u8(value: &u8) -> bool {
  *value == 0
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, TS)]
pub enum ShipAction {
  FireAction {
    weapon_id: usize,
    target: String,
    #[serde(
      default,
      skip_serializing_if = "Option::is_none",
      //with = "::serde_with::rust::unwrap_or_skip"
  )]
    #[ts(optional)]
    called_shot_system: Option<ShipSystem>,
    /// Which weapon type in the mount is firing.
    ///
    /// A mixed turret "may only use one type in a single combat round" (Core
    /// Rulebook p. 166), so it has to be told which.  `None` for a uniform
    /// mount, which has no choice to make -- and for every action written
    /// before mixed turrets existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    firing_kind: Option<WeaponType>,

    /// How many missiles or torpedoes to launch, when fewer than the mount
    /// throws by default -- a warning shot, or holding some back. `None` means
    /// the full salvo, which is what every action written before this said.
    /// Ignored by anything that is not a launcher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    salvo_size: Option<u16>,

    /// Which type of missile or torpedo to launch, of those the mount holds.
    /// `None` leaves it to the launcher: standard ones while it has any, then
    /// the next type it holds. Ignored by anything that is not a launcher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    warhead: Option<Warhead>,

    /// Fire Control points spent on this attack as a DM.
    ///
    /// "Allows the computer to fire a number of turrets per round equal to
    /// the listed number. Alternatively, it can give a positive DM to an
    /// attack equal to the listed number or any combination of the two"
    /// (Core Rulebook p. 161). So the program's score is a pool of points
    /// each round, and this is what this mount drew from it.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    fire_control_dm: u8,

    /// Whether the computer is firing this mount rather than a gunner.
    ///
    /// Costs one Fire Control point and brings no gunnery skill of its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    computer_fired: bool,
  },
  PointDefenseAction {
    weapon_id: usize,
    /// A ship to defend instead of this one.
    ///
    /// "A ship running the Point Defence package may use point defence
    /// batteries and the Point Defence (gunner) reaction to defend any ship
    /// within Close range. The Point Defence/2 package increases this range
    /// to Short" (High Guard p. 75). Absent means the usual thing: shooting
    /// down what is coming at you.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    protecting: Option<String>,
  },
  DeleteFireAction {
    weapon_id: usize,
  },
  /// Refill a launcher or sandcaster mount from stores, at the end of the
  /// round (Core Rulebook p. 168).
  ///
  /// Not merged with the mount's Fire or Point Defence: a spare gunner (one
  /// beyond the mounts) does the work while there is one free, and the mount
  /// fires as ordered. Spares go to Reloads in the order they were chosen;
  /// the first with none left is done by the mount's own gunner, and that
  /// mount makes no attack and no reaction this round (p. 172).
  ReloadAction {
    weapon_id: usize,
    /// Which type of missile or torpedo to load, of those in stores: the mount
    /// takes all it can hold, and puts back what is in the way. `None` fills
    /// the free places, with standard ones first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    warhead: Option<Warhead>,
  },
  /// Anti-action: withdraw the Reload on this mount, and with it the spare
  /// gunner it took.
  DeleteReloadAction {
    weapon_id: usize,
  },
  // Sensor actions. `operator` is which of the ship's sensor operators is
  // working it: one action each, so a ship with two operators can jam and lock
  // in the same round. Defaulted, so a ship with one operator need not say.
  JamMissiles {
    #[serde(default)]
    operator: usize,
  },
  BreakSensorLock {
    target: String,
    #[serde(default)]
    operator: usize,
  },
  SensorLock {
    target: String,
    #[serde(default)]
    operator: usize,
  },
  JamComms {
    target: String,
    #[serde(default)]
    operator: usize,
  },
  // Engineer actions, including Jump. `engineer` is which of them is on the
  // job, on the same terms as `operator` above.
  Jump {
    #[serde(default)]
    engineer: usize,
  },
  OverloadDrive {
    #[serde(default)]
    engineer: usize,
  },
  OverloadPlant {
    #[serde(default)]
    engineer: usize,
  },
  Repair {
    system: ShipSystem,
    #[serde(default)]
    engineer: usize,
  },
  /// A repair the ship's computer runs itself, through its repair drones.
  ///
  /// Auto-Repair "allows the computer to make a number of repair attempts per
  /// round equal to the listed number" and "requires the ship to carry repair
  /// drones" (Core Rulebook p. 161). It costs no one their action: the
  /// drones are the hands, and the program is what sends them.
  ComputerRepair {
    system: ShipSystem,
  },
  /// Anti-action: call the repair drones back from this system.
  DeleteComputerRepair {
    system: ShipSystem,
  },
  /// Offline System (Core Rulebook p. 171): power something down to free its
  /// draw, or bring it back. The book charges a round either way, and an
  /// Engineer (power) check to shut things down.
  SetPower {
    system: PowerSystem,
    online: bool,
    #[serde(default)]
    engineer: usize,
  },
  /// Captain-only action queued under the captain's own ship. Bundles the
  /// 2d6+leadership pre-resolution roll and the list of targets to apply +1
  /// boosts to. Resolved by [`Entities::resolve_leadership`]
  /// before any other action category.
  LeadershipCheck {
    boosts: Vec<BoostTarget>,
  },
  /// The captain revives `count` of the frozen watch, spare crew in low
  /// berths who replace crew lost to criticals "the following turn" (High
  /// Guard p. 27). It is the captain's action for the round, in place of
  /// the leadership check, and takes effect as the round ends. A count of 0
  /// withdraws it.
  ReviveWatch {
    count: u32,
  },
  /// The carrier's captain launches these craft from her berths, standing
  /// until all are out: through a powered launch tube, ten a tube a round
  /// (HG FAQ), the rest waiting for the next round, and they are
  /// on the plot as the round ends; with no working tube, through the berths
  /// in D3 rounds (1D for craft of 2,000 tons and up), the carrier pinned
  /// meanwhile (HG p. 61). One list per ship: a new list replaces the last,
  /// and an empty one withdraws it. Does not replace the leadership check:
  /// flight operations are an order, not the captain's own roll.
  Launch {
    craft: Vec<String>,
  },
  /// A craft's pilot brings her in to `carrier` at the end of this round's
  /// movement: on a Pilot check through a recovery deck (HG p. 104), or
  /// through a berth with both ships pinned for D3 (1D) rounds. Stands until
  /// she is aboard or the order is cleared, so a craft that fails, or finds
  /// the deck full, tries again next round.
  Land {
    carrier: String,
  },
  /// Anti-action: withdraw the craft's Land order.
  ClearLand,
  // Anti-actions: explicit "clear queued sensor/engineer action" intents.
  // Sent by the client when the user cancels a queued action (chooser → none,
  // or click-to-remove from the Actions list). Consumed in `merge`; never
  // stored in the queue.
  ClearSensorAction {
    #[serde(default)]
    operator: usize,
  },
  ClearEngineerAction {
    #[serde(default)]
    engineer: usize,
  },
  /// Anti-action mirroring `ClearSensorAction` / `ClearEngineerAction`. When
  /// merged, strips any prior `LeadershipCheck` from the queue and is itself
  /// dropped.
  ClearLeadershipCheck,
  /// Anti-action: withdraw everything the ship has queued. Fire orders stand
  /// from round to round until replaced, so a commander whose orders have
  /// changed sends this before giving the new ones.
  ClearActions,
}

/// Which engineer an action belongs to, or `None` if it is not one of theirs.
#[must_use]
pub fn engineer_of(action: &ShipAction) -> Option<usize> {
  match action {
    ShipAction::OverloadDrive { engineer }
    | ShipAction::OverloadPlant { engineer }
    | ShipAction::Repair { engineer, .. }
    | ShipAction::SetPower { engineer, .. }
    | ShipAction::Jump { engineer } => Some(*engineer),
    _ => None,
  }
}

/// Which sensor operator an action belongs to, or `None` if it is not one of
/// theirs.
#[must_use]
pub fn sensor_operator_of(action: &ShipAction) -> Option<usize> {
  match action {
    ShipAction::JamMissiles { operator }
    | ShipAction::BreakSensorLock { operator, .. }
    | ShipAction::SensorLock { operator, .. }
    | ShipAction::JamComms { operator, .. } => Some(*operator),
    _ => None,
  }
}

pub type ShipActionList = Vec<(String, Vec<ShipAction>)>;

/// How much of a ship's allowance of orders an action takes.
///
/// # Arguments
/// * `action` - The action.
///
/// # Returns
/// One, and one more for each boost or craft it names.
fn orders_in(action: &ShipAction) -> usize {
  let named = if let ShipAction::LeadershipCheck { boosts } = action {
    boosts.len()
  } else if let ShipAction::Launch { craft } = action {
    craft.len()
  } else {
    0
  };
  named.saturating_add(1)
}

/// Check that no ship would have too many orders, nor too many ships have any,
/// if new orders were merged with those already queued.
///
/// # Arguments
/// * `queued` - The orders queued for the round.
/// * `new_actions` - The orders to be merged with them.
///
/// # Errors
/// Returns a message naming the limit that would be passed.
pub fn check_action_count(queued: &ShipActionList, new_actions: &ShipActionList) -> Result<(), String> {
  if queued.len().saturating_add(new_actions.len()) > MAX_SHIPS_ORDERED {
    return Err(format!("No more than {MAX_SHIPS_ORDERED} ships can be given orders."));
  }
  let mut counts: HashMap<&str, usize> = HashMap::new();
  for (ship, actions) in queued.iter().chain(new_actions) {
    let count = counts.entry(ship).or_default();
    *count = actions.iter().map(orders_in).fold(*count, usize::saturating_add);
    if *count > MAX_SHIP_ACTIONS {
      return Err(format!("{ship} can't be given more than {MAX_SHIP_ACTIONS} orders."));
    }
  }
  Ok(())
}

/// Merge the new actions into the existing actions in the entities. A new order
/// replaces the one it conflicts with, whether that was queued before or came
/// earlier in the same list.
///
/// # Arguments
/// * `entities` - The entities to merge the actions into.  We pass this as we need both ship data and the existing actions.
/// * `new_actions` - The new actions to merge into the entities.
#[allow(clippy::too_many_lines)]
pub fn merge(entities: &mut Entities, new_actions: ShipActionList) {
  let ships = &entities.ships;
  let current = &mut entities.actions;
  // For each ship in the new action set
  for (next_ship, next_action_list) in new_actions {
    // A ship with nothing queued starts from an empty list, so her first orders follow the same rules as later ones.
    let first = !current.iter().any(|(ship_name, _)| ship_name == &next_ship);
    if first {
      current.push((next_ship.clone(), Vec::new()));
    }
    if let Some((_, current_actions)) = current.iter_mut().find(|(ship_name, _)| ship_name == &next_ship) {
      for next_action in next_action_list {
        match next_action {
          // One computer repair per system: ordering it twice is a slip, not
          // two attempts, and the pool is counted when the round resolves.
          ShipAction::ComputerRepair { system } => {
            current_actions
              .retain(|action| !matches!(action, ShipAction::ComputerRepair { system: s } if *s == system));
            current_actions.push(next_action.clone());
          }
          ShipAction::DeleteComputerRepair { system } => {
            current_actions
              .retain(|action| !matches!(action, ShipAction::ComputerRepair { system: s } if *s == system));
          }
          // A sensor action replaces that operator's previous one. Another
          // operator's stands: they are two people, and each gets a turn.
          ShipAction::JamMissiles { operator }
          | ShipAction::BreakSensorLock { operator, .. }
          | ShipAction::SensorLock { operator, .. }
          | ShipAction::JamComms { operator, .. } => {
            current_actions.retain(|action| sensor_operator_of(action) != Some(operator));
            current_actions.push(next_action.clone());
          }
          // Each fire action is added to the list of fire actions, but only if the weapon is not already in use.
          ShipAction::FireAction { weapon_id, .. } | ShipAction::PointDefenseAction { weapon_id, .. } => {
            current_actions.retain(|action| {
              !matches!(action, ShipAction::FireAction{weapon_id: id, ..} if *id == weapon_id)
                && !matches!(action, ShipAction::PointDefenseAction{weapon_id: id, ..} if *id == weapon_id)
            });
            current_actions.push(next_action.clone());
          }
          // A mount's Reload keeps its place in the queue when the list is
          // sent again: spare gunners go to Reloads in the order they were
          // chosen, so a resend must not move one to the back. It may ask for
          // another type of missile.
          ShipAction::ReloadAction { weapon_id, .. } => {
            let queued = current_actions
              .iter_mut()
              .find(|action| matches!(action, ShipAction::ReloadAction { weapon_id: id, .. } if *id == weapon_id));
            match queued {
              Some(queued) => *queued = next_action.clone(),
              None => current_actions.push(next_action.clone()),
            }
          }
          ShipAction::DeleteReloadAction { weapon_id } => {
            current_actions
              .retain(|action| !matches!(action, ShipAction::ReloadAction { weapon_id: id, .. } if *id == weapon_id));
          }
          // Delete the noted action.  Given the way we merge just omitting the FireAction or PointDefenseAction does not delete it.
          // We need a specific "anti-action" so we can differentiate between a client that is just missing some information and
          // one that actually wants to eliminate the action.
          ShipAction::DeleteFireAction { weapon_id } => {
            let Some(ship) = ships.get(&next_ship) else {
              continue;
            };
            let weapons = ship.weapons();
            // Orders name mounts by index, and the client may name one the ship doesn't have.
            let Some(weapon) = weapons.get(weapon_id) else {
              continue;
            };
            // Find a _similar_ weapon to the one being deleted and delete the highest number of that (to avoid race conditions)
            let highest_similar = current_actions
              .iter()
              .filter_map(|action| match action {
                ShipAction::PointDefenseAction { weapon_id, .. } | ShipAction::FireAction { weapon_id, .. } => {
                  Some(*weapon_id)
                }
                _ => None,
              })
              .filter(|id| weapons.get(*id) == Some(weapon))
              .max();
            let Some(highest_similar) = highest_similar else {
              continue;
            };

            // Retain everything except the FireAction with the highest number of the similar weapon
            current_actions.retain(|action| {
              !matches!(action, ShipAction::FireAction{weapon_id, ..} if *weapon_id == highest_similar)
                && !matches!(action, ShipAction::PointDefenseAction{weapon_id, ..} if *weapon_id == highest_similar)
            });
          }
          // One job per engineer, and a new one replaces whatever that
          // engineer was going to do. Jump is an engineer action.
          ShipAction::OverloadDrive { engineer }
          | ShipAction::OverloadPlant { engineer }
          | ShipAction::Repair { engineer, .. }
          | ShipAction::SetPower { engineer, .. }
          | ShipAction::Jump { engineer } => {
            current_actions.retain(|action| engineer_of(action) != Some(engineer));
            current_actions.push(next_action.clone());
          }
          // Each leadership check replaces the previous one (only one per
          // ship per turn), and the captain's revive, which is the same
          // person's action.
          ShipAction::LeadershipCheck { .. } => {
            current_actions
              .retain(|action| !matches!(action, ShipAction::LeadershipCheck { .. } | ShipAction::ReviveWatch { .. }));
            current_actions.push(next_action.clone());
          }
          // A revive replaces the captain's earlier revive and leadership
          // check alike; a count of 0 is the captain changing their mind.
          ShipAction::ReviveWatch { count } => {
            current_actions
              .retain(|action| !matches!(action, ShipAction::LeadershipCheck { .. } | ShipAction::ReviveWatch { .. }));
            if count > 0 {
              current_actions.push(next_action.clone());
            }
          }
          // One launch list a carrier: the newest is the whole order, and an
          // empty list is the captain standing the deck down.
          ShipAction::Launch { ref craft } => {
            current_actions.retain(|action| !matches!(action, ShipAction::Launch { .. }));
            if !craft.is_empty() {
              current_actions.push(next_action.clone());
            }
          }
          // One carrier to land on; the newest order is the one that stands.
          ShipAction::Land { .. } => {
            current_actions.retain(|action| !matches!(action, ShipAction::Land { .. }));
            current_actions.push(next_action.clone());
          }
          ShipAction::ClearLand => {
            current_actions.retain(|action| !matches!(action, ShipAction::Land { .. }));
          }
          // Anti-actions: strip the matching kind, don't push anything.
          ShipAction::ClearSensorAction { operator } => {
            current_actions.retain(|action| sensor_operator_of(action) != Some(operator));
          }
          ShipAction::ClearEngineerAction { engineer } => {
            current_actions.retain(|action| engineer_of(action) != Some(engineer));
          }
          ShipAction::ClearLeadershipCheck => {
            current_actions.retain(|action| !matches!(action, ShipAction::LeadershipCheck { .. }));
          }
          ShipAction::ClearActions => current_actions.clear(),
        }
      }
    }
    if first && current.last().is_some_and(|(_, actions)| actions.is_empty()) {
      current.pop();
    }
  }

  debug!("(Action.merge) Merged actions are {:?}", entities.actions);
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::entity::Vec3;
  use crate::ship::{Ship, ShipDesignTemplate};
  use std::sync::Arc;

  fn make_ship_map(name: &str, dodge: u8, assist: bool) -> BTreeMap<String, Ship> {
    let mut ship = Ship::new(
      name.to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &Arc::new(ShipDesignTemplate::default()),
      None,
      None,
    );
    if dodge > 0 {
      ship
        .set_pilot_actions(Some(dodge), Some(assist))
        .expect("(test) set_pilot_actions failed");
    } else if assist {
      ship
        .set_pilot_actions(None, Some(assist))
        .expect("(test) set_pilot_actions failed");
    }
    let mut map: BTreeMap<String, Ship> = BTreeMap::new();
    map.insert(name.to_string(), ship);
    map
  }

  /// What the captain's console actually sends: the ship's whole order list,
  /// fire orders and the inspire list together, over and over as boxes are
  /// ticked. The inspire on a gun has to survive that.
  #[test]
  fn a_fire_boost_survives_the_list_being_resent() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship(
      "Exec".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &design,
      None,
      None,
    );
    entities.add_ship(
      "Quarry".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &design,
      None,
      None,
    );

    let fire = ShipAction::FireAction {
      weapon_id: 0,
      target: "Quarry".to_string(),
      called_shot_system: None,
      salvo_size: None,
      warhead: None,
      firing_kind: None,
      fire_control_dm: 0,
      computer_fired: false,
    };
    let inspire = |boosts: Vec<BoostTarget>| ShipAction::LeadershipCheck { boosts };
    let gun = BoostTarget::Fire {
      ship: "Exec".to_string(),
      weapon_id: 0,
    };
    let engine_room = BoostTarget::Engineer {
      ship: "Exec".to_string(),
      engineer: 0,
    };

    // The gunner's order goes up first, as it does at the table.
    merge(&mut entities, vec![("Exec".to_string(), vec![fire.clone()])]);
    // Then the captain ticks the engineer, and then the gun.
    merge(
      &mut entities,
      vec![("Exec".to_string(), vec![fire.clone(), inspire(vec![engine_room.clone()])])],
    );
    merge(
      &mut entities,
      vec![("Exec".to_string(), vec![fire, inspire(vec![engine_room.clone(), gun.clone()])])],
    );

    let queued = entities
      .actions
      .iter()
      .find(|(ship, _)| ship == "Exec")
      .map(|(_, actions)| actions.clone())
      .expect("Exec has orders");
    let boosts = queued
      .iter()
      .find_map(|action| match action {
        ShipAction::LeadershipCheck { boosts } => Some(boosts.clone()),
        _ => None,
      })
      .expect("the captain's inspire list is queued");
    assert!(boosts.contains(&engine_room), "the engineer's inspire survived: {boosts:?}");
    assert!(boosts.contains(&gun), "so should the gun's: {boosts:?}");
  }

  /// A Reload sits beside the mount's Fire rather than replacing it, keeps
  /// its place when the list is sent again, and is withdrawn by its
  /// anti-action.
  /// The captain's revive is their action for the round: it replaces a
  /// queued leadership check and is replaced by one, and a count of 0
  /// withdraws it.
  #[test]
  fn a_revive_is_the_captains_action() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship(
      "Exec".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &design,
      None,
      None,
    );
    let queued = |entities: &Entities| -> Vec<ShipAction> {
      entities
        .actions
        .iter()
        .find(|(ship, _)| ship == "Exec")
        .map_or_default(|(_, actions)| actions.clone())
    };
    let inspire = ShipAction::LeadershipCheck {
      boosts: vec![BoostTarget::Evade {
        ship: "Exec".to_string(),
      }],
    };
    let revive = |count| ShipAction::ReviveWatch { count };

    merge(&mut entities, vec![("Exec".to_string(), vec![inspire.clone()])]);
    merge(&mut entities, vec![("Exec".to_string(), vec![revive(10)])]);
    assert_eq!(queued(&entities), vec![revive(10)]);
    merge(&mut entities, vec![("Exec".to_string(), vec![revive(4)])]);
    assert_eq!(queued(&entities), vec![revive(4)]);
    merge(&mut entities, vec![("Exec".to_string(), vec![inspire.clone()])]);
    assert_eq!(queued(&entities), vec![inspire]);
    merge(&mut entities, vec![("Exec".to_string(), vec![revive(0)])]);
    assert_eq!(queued(&entities), vec![]);
    // A withdrawal for a ship with nothing queued queues nothing.
    merge(&mut entities, vec![("Exec".to_string(), vec![revive(0)])]);
    assert_eq!(queued(&entities), vec![]);
  }

  #[test]
  fn a_reload_keeps_its_place_and_its_mounts_fire() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship(
      "Exec".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &design,
      None,
      None,
    );
    let fire = ShipAction::FireAction {
      weapon_id: 0,
      target: "Quarry".to_string(),
      called_shot_system: None,
      salvo_size: None,
      warhead: None,
      firing_kind: None,
      fire_control_dm: 0,
      computer_fired: false,
    };
    let reload = |weapon_id| ShipAction::ReloadAction {
      weapon_id,
      warhead: None,
    };
    let queued = |entities: &Entities| entities.actions.iter().find(|(ship, _)| ship == "Exec").unwrap().1.clone();

    merge(&mut entities, vec![("Exec".to_string(), vec![fire.clone(), reload(1)])]);
    merge(&mut entities, vec![("Exec".to_string(), vec![reload(0)])]);
    assert_eq!(queued(&entities), vec![fire.clone(), reload(1), reload(0)]);

    // The console sends the whole list again, in its own order.
    merge(
      &mut entities,
      vec![("Exec".to_string(), vec![reload(0), reload(1), fire.clone()])],
    );
    assert_eq!(
      queued(&entities),
      vec![reload(1), reload(0), fire.clone()],
      "the reloads keep their order"
    );

    merge(
      &mut entities,
      vec![("Exec".to_string(), vec![ShipAction::DeleteReloadAction { weapon_id: 1 }])],
    );
    assert_eq!(queued(&entities), vec![reload(0), fire]);
  }

  /// The repair drones go to a system once however often they are sent, and
  /// calling them back from it leaves their other systems alone.
  #[test]
  fn repair_drones_are_sent_once_and_can_be_called_back() {
    let mut entities = Entities::default();
    let send = |system| ShipAction::ComputerRepair { system };
    let both = vec![send(ShipSystem::Sensors), send(ShipSystem::Armor)];
    merge(&mut entities, vec![("Exec".to_string(), both.clone())]);
    merge(&mut entities, vec![("Exec".to_string(), both.clone())]);
    assert_eq!(entities.actions, vec![("Exec".to_string(), both)]);

    let call_back = ShipAction::DeleteComputerRepair {
      system: ShipSystem::Sensors,
    };
    merge(&mut entities, vec![("Exec".to_string(), vec![call_back])]);
    assert_eq!(entities.actions, vec![("Exec".to_string(), vec![send(ShipSystem::Armor)])]);
  }

  /// A carrier's launch list is one order: resent, it replaces the last;
  /// empty, it withdraws it. It sits beside the captain's leadership check.
  #[test]
  fn a_launch_list_replaces_the_last_and_an_empty_one_withdraws_it() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship(
      "Wind".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &design,
      None,
      None,
    );
    let queued = |entities: &Entities| -> Vec<ShipAction> {
      entities
        .actions
        .iter()
        .find(|(ship, _)| ship == "Wind")
        .map_or_default(|(_, actions)| actions.clone())
    };
    let launch = |names: &[&str]| ShipAction::Launch {
      craft: names.iter().map(ToString::to_string).collect(),
    };
    let inspire = ShipAction::LeadershipCheck { boosts: vec![] };
    // An empty list for a ship with nothing queued queues nothing.
    merge(&mut entities, vec![("Wind".to_string(), vec![launch(&[])])]);
    assert_eq!(queued(&entities), vec![]);
    merge(
      &mut entities,
      vec![("Wind".to_string(), vec![inspire.clone(), launch(&["A", "B"])])],
    );
    assert_eq!(queued(&entities), vec![inspire.clone(), launch(&["A", "B"])]);
    merge(&mut entities, vec![("Wind".to_string(), vec![launch(&["C"])])]);
    assert_eq!(queued(&entities), vec![inspire.clone(), launch(&["C"])]);
    merge(&mut entities, vec![("Wind".to_string(), vec![launch(&[])])]);
    assert_eq!(queued(&entities), vec![inspire]);
  }

  /// A craft has one carrier to land on, the latest ordered, until the
  /// order is cleared.
  #[test]
  fn a_land_order_is_replaced_or_cleared() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship(
      "Gale".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &design,
      None,
      None,
    );
    let queued = |entities: &Entities| -> Vec<ShipAction> {
      entities
        .actions
        .iter()
        .find(|(ship, _)| ship == "Gale")
        .map_or_default(|(_, actions)| actions.clone())
    };
    let land = |carrier: &str| ShipAction::Land {
      carrier: carrier.to_string(),
    };
    merge(&mut entities, vec![("Gale".to_string(), vec![ShipAction::ClearLand])]);
    assert_eq!(queued(&entities), vec![]);
    merge(&mut entities, vec![("Gale".to_string(), vec![land("Wind")])]);
    merge(&mut entities, vec![("Gale".to_string(), vec![land("Sirocco")])]);
    assert_eq!(queued(&entities), vec![land("Sirocco")]);
    merge(&mut entities, vec![("Gale".to_string(), vec![ShipAction::ClearLand])]);
    assert_eq!(queued(&entities), vec![]);
  }

  #[test]
  fn test_boost_target_alive_evade_requires_dodge_thrust() {
    // Ship exists, dodge_thrust = 0 -> not alive.
    let ships = make_ship_map("S1", 0, false);
    let target = BoostTarget::Evade { ship: "S1".to_string() };
    let actions: ShipActionList = vec![];
    assert!(!boost_target_alive(&target, &actions, &ships));

    // Ship exists, dodge_thrust > 0 -> alive.
    let ships = make_ship_map("S1", 2, false);
    assert!(boost_target_alive(&target, &actions, &ships));

    // Ship missing -> not alive.
    let empty: BTreeMap<String, Ship> = BTreeMap::new();
    assert!(!boost_target_alive(&target, &actions, &empty));
  }

  #[test]
  fn test_boost_target_alive_assist_gunner_requires_flag() {
    // Ship exists, assist_gunners = false -> not alive.
    let ships = make_ship_map("S1", 0, false);
    let target = BoostTarget::AssistGunner { ship: "S1".to_string() };
    let actions: ShipActionList = vec![];
    assert!(!boost_target_alive(&target, &actions, &ships));

    // Ship exists, assist_gunners = true -> alive.
    let ships = make_ship_map("S1", 0, true);
    assert!(boost_target_alive(&target, &actions, &ships));

    // Ship missing -> not alive.
    let empty: BTreeMap<String, Ship> = BTreeMap::new();
    assert!(!boost_target_alive(&target, &actions, &empty));
  }

  /// Withdrawing fire for a mount the ship doesn't have leaves its orders as
  /// they were.
  #[test]
  fn deleting_fire_for_a_missing_mount_changes_nothing() {
    let mut entities = Entities::default();
    let design = Arc::new(ShipDesignTemplate::default());
    entities.add_ship(
      "Exec".to_string(),
      Vec3::new(0.0, 0.0, 0.0),
      Vec3::new(0.0, 0.0, 0.0),
      &design,
      None,
      None,
    );
    let queued = vec![
      ShipAction::PointDefenseAction {
        weapon_id: 0,
        protecting: None,
      },
      ShipAction::PointDefenseAction {
        weapon_id: 500,
        protecting: None,
      },
    ];
    merge(&mut entities, vec![("Exec".to_string(), queued.clone())]);
    merge(
      &mut entities,
      vec![("Exec".to_string(), vec![ShipAction::DeleteFireAction { weapon_id: 500 }])],
    );
    assert_eq!(entities.actions, vec![("Exec".to_string(), queued)]);
  }

  #[test]
  fn a_ship_can_have_only_so_many_orders_queued() {
    let orders = |ship: &str, count| vec![(ship.to_string(), vec![ShipAction::ClearLand; count])];
    let queued = orders("Exec", MAX_SHIP_ACTIONS / 2);
    assert!(check_action_count(&queued, &orders("Exec", MAX_SHIP_ACTIONS / 2)).is_ok());
    assert!(check_action_count(&queued, &orders("Exec", MAX_SHIP_ACTIONS / 2 + 1)).is_err());
    // Another ship's orders are her own.
    assert!(check_action_count(&queued, &orders("Other", MAX_SHIP_ACTIONS)).is_ok());
    // One ship named twice in a message has the orders of both.
    let twice = [orders("Other", MAX_SHIP_ACTIONS), orders("Other", 1)].concat();
    assert!(check_action_count(&queued, &twice).is_err());
  }

  #[test]
  fn each_boost_and_craft_an_order_names_counts_as_an_order() {
    let boost = BoostTarget::Fire {
      ship: "Exec".to_string(),
      weapon_id: 0,
    };
    let list = |named| {
      [
        ShipAction::LeadershipCheck {
          boosts: vec![boost.clone(); named],
        },
        ShipAction::Launch {
          craft: vec!["Fighter".to_string(); named],
        },
      ]
    };
    for order in list(MAX_SHIP_ACTIONS - 1) {
      assert!(check_action_count(&Vec::new(), &vec![("Exec".to_string(), vec![order])]).is_ok());
    }
    for order in list(MAX_SHIP_ACTIONS) {
      assert!(check_action_count(&Vec::new(), &vec![("Exec".to_string(), vec![order])]).is_err());
    }
  }

  #[test]
  fn a_ships_first_orders_follow_the_same_rules_as_later_ones() {
    let fire = |target: &str| ShipAction::FireAction {
      weapon_id: 0,
      target: target.to_string(),
      called_shot_system: None,
      computer_fired: false,
      firing_kind: None,
      salvo_size: None,
      warhead: None,
      fire_control_dm: 0,
    };
    let orders = vec![("Exec".to_string(), vec![fire("One"), fire("One"), fire("Two")])];
    let mut entities = Entities::new();
    merge(&mut entities, orders);
    assert_eq!(entities.actions, vec![("Exec".to_string(), vec![fire("Two")])]);

    // Orders that leave nothing to do leave the ship out of the queue.
    let nothing = vec![("Other".to_string(), vec![ShipAction::ClearLand])];
    merge(&mut entities, nothing);
    assert_eq!(entities.actions.len(), 1);
  }

  #[test]
  fn only_so_many_ships_can_have_orders_queued() {
    let ships = |count| {
      (0..count)
        .map(|number| (format!("Ship {number}"), Vec::new()))
        .collect::<ShipActionList>()
    };
    assert!(check_action_count(&ships(1), &ships(MAX_SHIPS_ORDERED - 1)).is_ok());
    assert!(check_action_count(&ships(1), &ships(MAX_SHIPS_ORDERED)).is_err());
  }
}
