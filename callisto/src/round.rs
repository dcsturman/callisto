//! Playing one round: every queued order carried out, everything moved, and
//! what happened reported.
//!
//! [`Entities::play_round`] puts the phases in order. The rules of each phase
//! live with their subject: leadership in [`crate::action`], shooting and
//! sensors in [`crate::entity`] and [`crate::combat`], carriers in
//! [`crate::flight`], and reloading in [`crate::reload`].

use std::collections::{BTreeMap, HashMap, HashSet};

use rand::RngCore;

use crate::action::{ShipAction, ShipActionList};
use crate::entity::Entities;
use crate::flight;
use crate::payloads::{EffectMsg, RoundSummary};
use crate::reload::{self, Reload};
use crate::ship::{Ship, Team};
use crate::summary;
use crate::{debug, warn};

/// A round's orders, sorted by the phase that carries them out. Each list has
/// an entry for every ship in play with orders queued, empty if none of them
/// belong to that phase.
#[derive(Default)]
struct RoundOrders {
  /// Attacks.
  fire: ShipActionList,
  /// Sensor locks, breaking them, and jamming comms. Attacks depend on
  /// these, so they come before them.
  sensor: ShipActionList,
  /// Jamming missiles. It acts on the missiles in flight, so it comes after
  /// the attacks: a missile launched at close range hits in the round it is
  /// launched, and this is the only chance to jam it.
  jam_missiles: ShipActionList,
  /// Gunners held back to shoot down missiles.
  point_defense: ShipActionList,
  /// Everything the engineers do, jumps included, as the round ends.
  engineer: ShipActionList,
}

impl RoundOrders {
  /// Sorts the queued orders of every ship in play.
  ///
  /// # Arguments
  /// * `actions` - The queue, by ship.
  /// * `ships` - The ships in play. Orders for any other are left out.
  ///
  /// # Returns
  /// Copies of the orders, in the order they were queued.
  fn sort(actions: &ShipActionList, ships: &BTreeMap<String, Ship>) -> Self {
    let mut orders = RoundOrders::default();
    for (ship_name, ship_actions) in actions {
      if !ships.contains_key(ship_name) {
        warn!("(RoundOrders.sort) Cannot find ship {} for actions.", ship_name);
        continue;
      }
      let (mut fire, mut sensor, mut jam_missiles, mut point_defense, mut engineer) =
        (vec![], vec![], vec![], vec![], vec![]);
      for action in ship_actions {
        let phase = match action {
          ShipAction::FireAction { .. } | ShipAction::DeleteFireAction { .. } => &mut fire,
          ShipAction::PointDefenseAction { .. } => &mut point_defense,
          ShipAction::JamMissiles { .. } => &mut jam_missiles,
          ShipAction::BreakSensorLock { .. } | ShipAction::SensorLock { .. } | ShipAction::JamComms { .. } => {
            &mut sensor
          }
          // The computer's own repair rides with the engineers' orders: it is
          // resolved in the same pass, and costs nobody an action.
          ShipAction::OverloadDrive { .. }
          | ShipAction::OverloadPlant { .. }
          | ShipAction::Repair { .. }
          | ShipAction::ComputerRepair { .. }
          | ShipAction::SetPower { .. }
          | ShipAction::Jump { .. } => &mut engineer,
          // The leadership, revive, reload and flight phases read the queue
          // themselves. `merge` consumes the orders that withdraw others, so
          // none should be here, and one that is has nothing to do.
          ShipAction::LeadershipCheck { .. }
          | ShipAction::ReviveWatch { .. }
          | ShipAction::ReloadAction { .. }
          | ShipAction::DeleteReloadAction { .. }
          | ShipAction::Launch { .. }
          | ShipAction::Land { .. }
          | ShipAction::ClearLand
          | ShipAction::DeleteComputerRepair { .. }
          | ShipAction::ClearSensorAction { .. }
          | ShipAction::ClearEngineerAction { .. }
          | ShipAction::ClearLeadershipCheck
          | ShipAction::ClearActions => continue,
        };
        phase.push(action.clone());
      }
      orders.fire.push((ship_name.clone(), fire));
      orders.sensor.push((ship_name.clone(), sensor));
      orders.jam_missiles.push((ship_name.clone(), jam_missiles));
      orders.point_defense.push((ship_name.clone(), point_defense));
      orders.engineer.push((ship_name.clone(), engineer));
    }
    orders
  }

  /// Sets aside the attacks and point defence of every mount its own gunner
  /// is reloading, which can do neither this round (Core Rulebook p. 172).
  /// They stay in the queue for the next.
  ///
  /// # Arguments
  /// * `reloading` - The mounts being reloaded, by ship.
  fn hold_fire_while_reloading(&mut self, reloading: &HashMap<String, Vec<usize>>) {
    for (ship_name, ship_actions) in self.fire.iter_mut().chain(self.point_defense.iter_mut()) {
      if let Some(busy) = reloading.get(ship_name) {
        ship_actions.retain(|action| {
          !matches!(action,
            ShipAction::FireAction { weapon_id, .. } | ShipAction::PointDefenseAction { weapon_id, .. }
              if busy.contains(weapon_id))
        });
      }
    }
  }

  /// Sets aside the attacks of every ship that a berth operation holds still
  /// (High Guard p. 61). Reactions stand: the deck is busy, the gunners are
  /// not.
  ///
  /// # Arguments
  /// * `pinned` - The ships held still.
  fn hold_fire_while_pinned(&mut self, pinned: &HashSet<String>) {
    for (ship_name, ship_actions) in &mut self.fire {
      if pinned.contains(ship_name) {
        ship_actions.retain(|action| !matches!(action, ShipAction::FireAction { .. }));
      }
    }
  }

  /// The ships that attack this round.
  ///
  /// # Returns
  /// The name of every ship with an attack that was not set aside.
  fn attackers(&self) -> HashSet<String> {
    self
      .fire
      .iter()
      .filter(|(_, actions)| actions.iter().any(|action| matches!(action, ShipAction::FireAction { .. })))
      .map(|(ship_name, _)| ship_name.clone())
      .collect()
  }
}

impl Entities {
  /// Plays one round: carries out the queued orders, moves everything, and
  /// readies the ships for the next.
  ///
  /// # Arguments
  /// * `rng` - The round's dice.
  /// * `summarise` - Whether to add up the round. Training plays millions of
  ///   rounds nobody reads a summary of.
  ///
  /// # Returns
  /// What happened, in the order players are shown it, and the round's
  /// summary, which is empty unless `summarise` is set.
  pub fn play_round(&mut self, rng: &mut dyn RngCore, summarise: bool) -> (Vec<EffectMsg>, RoundSummary) {
    self.note_disguises();
    self.drop_orders_without_weapons();

    let (boost_map, mut effects) = self.resolve_leadership();

    debug!("(Entities.play_round) Ship actions: {:?}", self.actions);
    let mut orders = RoundOrders::sort(&self.actions, &self.ships);
    let revives = self.revive_orders();

    // Who reloads what is settled from the ships as the round starts.
    let (reloads, mut reload_lines) = self.reload_orders();
    let reloading: HashMap<String, Vec<usize>> = reloads
      .iter()
      .map(|(ship_name, reloads)| (ship_name.clone(), reload::busy(reloads)))
      .collect();
    orders.hold_fire_while_reloading(&reloading);

    // The round's Launch orders become flight operations, which can pin a ship.
    effects.append(&mut flight::begin_round(self, rng));
    orders.hold_fire_while_pinned(&flight::pinned_ships(self));

    // What is done to each ship is noted on her as it happens, for the round
    // summary, so last round's notes go first. Craft aboard too, so one that
    // launches does not bring in what happened before she landed.
    for ship in self.ships.values_mut() {
      ship.taken.clear();
      ship.under_fire = false;
      for craft in &mut ship.embarked {
        craft.taken.clear();
        craft.under_fire = false;
      }
    }

    // Ships attack as they were when the round started, while damage goes onto
    // the ships in play. So attacks are simultaneous: a ship damaged or
    // destroyed this round still makes hers.
    let ship_snapshot: BTreeMap<String, Ship> = self.ship_deep_copy();

    // A ship still running dark as the round runs loses its locks, before any
    // shot could use them. Not when the switch was thrown: a crew that turned
    // their sensors off and back on before the round lose nothing.
    effects.append(&mut self.drop_locks_of_dark_ships());

    effects.append(&mut self.sensor_actions(&orders.sensor, &boost_map, rng));
    effects.append(&mut self.fire_actions(
      &orders.fire,
      &orders.point_defense,
      &reloading,
      &ship_snapshot,
      &boost_map,
      rng,
    ));
    effects.append(&mut self.sensor_actions(&orders.jam_missiles, &boost_map, rng));

    // Broad Spectrum EW jams for any ship whose operator did not: the program
    // takes the same action, without the sensop and without their skill, and
    // a salvo can only be jammed once (High Guard p. 74).
    let jammed_by_hand: HashSet<String> = orders
      .jam_missiles
      .iter()
      .filter(|(_, actions)| !actions.is_empty())
      .map(|(ship_name, _)| ship_name.clone())
      .collect();
    effects.append(&mut self.broad_spectrum_pass(&jammed_by_hand, rng));

    // Reloads land after fire, so a mount a spare gunner reloads both fires
    // and is refilled this round; and before movement.
    effects.append(&mut reload_lines);
    for (ship_name, reloads) in &reloads {
      if let Some(ship) = self.ships.get_mut(ship_name) {
        effects.append(&mut reload::apply(ship, reloads));
      }
    }

    // Movement comes after combat, so a ship whose drive was hit this round
    // may not move as far as her plan asks.
    effects.append(&mut self.update_all(&ship_snapshot, &boost_map, rng));

    // Flight operations resolve after movement: craft due out take the plot
    // (to act from next round), Land orders are checked where the ships now
    // are, and a craft that has had a round aboard is rearmed. Before the
    // engineers, so a carrier that jumps this round takes aboard what landed
    // and leaves behind what launched.
    effects.append(&mut flight::end_round(self, &ship_snapshot, rng));

    // Last round's overloads run out before the engineers act, so that the
    // bonuses they win now last through the next round.
    for ship in self.ships.values_mut() {
      ship.reset_temporary_bonuses();
    }
    effects.append(&mut self.engineer_actions(&orders.engineer, &boost_map, rng));

    // Ion losses turn over once the engineers have acted, so that a loss covers
    // the whole of its rounds, jumps and repairs included, and none of the
    // round the hit was made in.
    for ship in self.ships.values_mut() {
      ship.turn_over_ion_losses();
    }

    // The round's damage, power switching and overloads running out can leave
    // a standing dodge more thrust than the drive now gives: cut it to fit, so
    // next round's orders start from the drive she really has.
    for ship in self.ships.values_mut() {
      ship.fit_pilot_reserve();
    }

    // The frozen watch comes out of the berths for next round.
    effects.append(&mut self.revive_watch_pass(&revives));

    // Detection runs last, after movement and after any ship has jumped out.
    // The trigger for losing a stealthed ship is the range opening, which needs
    // both the start-of-round positions in `ship_snapshot` and the end-of-round
    // ones; running here also means a player sees a new contact before queueing
    // the orders that would use it.
    effects.append(&mut self.detection_pass(&ship_snapshot, &orders.attackers(), &boost_map, rng));

    // Hand-offs run immediately after, so a contact acquired this round is
    // shared this round. The rules make it automatic: no check, no action,
    // only Bandwidth.
    effects.append(&mut self.sensor_handoff_pass());

    // Jamming lasts the round it was made in.
    self.clear_comms_jamming();

    // A disabled bridge station is out for the round it was hit in and the
    // next, so this runs after everything that checks one.
    self.tick_bridge_stations();

    self.reset_actions();

    self.colour_effects(&mut effects, &ship_snapshot);

    let summary = if summarise {
      summary::round_summary(&ship_snapshot, self)
    } else {
      RoundSummary::default()
    };
    self.forget_disguises_in_play();
    self.round = self.round.saturating_add(1);
    (effects, summary)
  }

  /// Finds the captains' orders to revive crew from the frozen watch.
  ///
  /// # Returns
  /// Each order's ship and how many crew to revive.
  fn revive_orders(&self) -> Vec<(String, u32)> {
    self
      .actions
      .iter()
      .flat_map(|(ship_name, ship_actions)| {
        ship_actions.iter().filter_map(move |action| {
          if let ShipAction::ReviveWatch { count } = action {
            Some((ship_name.clone(), *count))
          } else {
            None
          }
        })
      })
      .collect()
  }

  /// Settles which gunner reloads which mount on each ship.
  ///
  /// # Returns
  /// The reloads of every ship that has any, and a message for each order
  /// that was refused.
  fn reload_orders(&self) -> (Vec<(String, Vec<Reload>)>, Vec<EffectMsg>) {
    let mut refusals: Vec<EffectMsg> = Vec::new();
    let reloads = self
      .actions
      .iter()
      .filter_map(|(ship_name, ship_actions)| {
        let ship = self.ships.get(ship_name)?;
        let (reloads, mut refused) = reload::assign(ship, ship_actions);
        refusals.append(&mut refused);
        (!reloads.is_empty()).then(|| (ship_name.clone(), reloads))
      })
      .collect();
    (reloads, refusals)
  }

  /// Marks each ship named in the round's results with her team, for the
  /// client to colour.
  ///
  /// # Arguments
  /// * `effects` - The results to mark.
  /// * `ship_snapshot` - The ships as the round started, so that one destroyed
  ///   in it still reports in her own team's colour. One gone before that can
  ///   still be named, by the missiles she left in flight.
  fn colour_effects(&self, effects: &mut [EffectMsg], ship_snapshot: &BTreeMap<String, Ship>) {
    let launchers = self.launchers.iter().map(|(name, launcher)| (name, launcher.team));
    let teams: HashMap<String, Option<Team>> = launchers
      .chain(ship_snapshot.iter().map(|(name, ship)| (name, ship.team)))
      .map(|(name, team)| (name.clone(), team))
      .collect();
    for effect in effects {
      effect.colour_from(&teams);
    }
  }
}
