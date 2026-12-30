//! The types of missile and torpedo, and what each one does (High Guard pp. 38-41).
//!
//! A launcher fires whichever type is loaded, so the type belongs to the
//! ammunition rather than to the weapon. What isn't listed for a type is as for
//! a standard missile or torpedo.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ship::{WeaponProfile, WeaponType};

/// What kind of missile or torpedo it is.
///
/// The order is the one a launcher uses when nobody chooses: it fires, and is
/// loaded with, the first type there is.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, TS)]
pub enum Warhead {
  #[default]
  Standard,
  Advanced,
  LongRange,
  Ion,
  Nuclear,
  BombPumped,
  Plasma,
}

/// The types of missile, in the order a launcher uses them.
const MISSILES: [Warhead; 5] = [
  Warhead::Standard,
  Warhead::Advanced,
  Warhead::LongRange,
  Warhead::Ion,
  Warhead::Nuclear,
];

/// The types of torpedo, in the order a launcher uses them.
const TORPEDOES: [Warhead; 6] = [
  Warhead::Standard,
  Warhead::Advanced,
  Warhead::Ion,
  Warhead::Nuclear,
  Warhead::BombPumped,
  Warhead::Plasma,
];

/// The rules for one type of missile or torpedo (High Guard pp. 38 and 41).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WarheadRules {
  pub tl: u8,
  /// Its acceleration, in G.
  pub thrust: u8,
  pub damage_dice: u8,
  /// What the roll is multiplied by: 10 for a Destructive weapon (High Guard
  /// p. 30), or the number an ion warhead's Power loss is multiplied by.
  pub factor: u32,
  pub ap: u8,
  /// Whether it has the Smart trait (Core Rulebook p. 173).
  pub smart: bool,
}

impl Warhead {
  /// Lists the types a weapon can fire.
  ///
  /// # Arguments
  /// * `kind` - The weapon.
  ///
  /// # Returns
  /// The types, in the order a launcher uses them. None for a weapon that
  /// fires neither missiles nor torpedoes.
  #[must_use]
  pub const fn for_kind(kind: WeaponType) -> &'static [Warhead] {
    match kind {
      WeaponType::Missile => &MISSILES,
      WeaponType::Torpedo => &TORPEDOES,
      WeaponType::Beam
      | WeaponType::Pulse
      | WeaponType::Sand
      | WeaponType::Particle
      | WeaponType::Fusion
      | WeaponType::Plasma
      | WeaponType::Railgun
      | WeaponType::Meson
      | WeaponType::MassDriver
      | WeaponType::Repulsor
      | WeaponType::Ion
      | WeaponType::PointDefense => &[],
    }
  }

  /// Whether this is a standard missile or torpedo. It takes a reference
  /// because that is what `skip_serializing_if` calls.
  ///
  /// # Returns
  /// `true` for the standard type.
  #[allow(clippy::trivially_copy_pass_by_ref)]
  #[must_use]
  pub fn is_standard(&self) -> bool {
    *self == Warhead::Standard
  }

  /// Whether the warhead is nuclear, so that nuclear dampers stop it and it
  /// has the Radiation trait.
  ///
  /// # Returns
  /// `true` for the nuclear type.
  #[must_use]
  pub fn is_nuclear(self) -> bool {
    self == Warhead::Nuclear
  }

  /// Looks up the rules for this type.
  ///
  /// # Arguments
  /// * `kind` - `Torpedo` for a torpedo. Anything else is a missile.
  ///
  /// # Returns
  /// The rules. A type the weapon can't fire has those of the other weapon's.
  #[must_use]
  pub const fn rules(self, kind: WeaponType) -> WarheadRules {
    let standard = WarheadRules {
      tl: 7,
      thrust: 10,
      damage_dice: 0,
      factor: 1,
      ap: 0,
      smart: true,
    };
    let torpedo = matches!(kind, WeaponType::Torpedo);
    match self {
      Warhead::Standard => WarheadRules {
        damage_dice: if torpedo { 6 } else { 4 },
        ..standard
      },
      Warhead::Advanced => WarheadRules {
        tl: 14,
        thrust: 15,
        damage_dice: if torpedo { 7 } else { 5 },
        ..standard
      },
      Warhead::LongRange => WarheadRules {
        tl: 8,
        thrust: 15,
        damage_dice: 3,
        ..standard
      },
      Warhead::Ion if torpedo => WarheadRules {
        tl: 9,
        damage_dice: 4,
        factor: 10,
        ..standard
      },
      Warhead::Ion => WarheadRules {
        tl: 12,
        thrust: 12,
        damage_dice: 2,
        factor: 5,
        smart: false,
        ..standard
      },
      Warhead::Nuclear => WarheadRules {
        tl: if torpedo { 7 } else { 6 },
        damage_dice: if torpedo { 2 } else { 1 },
        factor: 10,
        ..standard
      },
      Warhead::BombPumped => WarheadRules {
        tl: 9,
        damage_dice: 4,
        ..standard
      },
      Warhead::Plasma => WarheadRules {
        tl: 12,
        damage_dice: 1,
        factor: 10,
        ap: 10,
        ..standard
      },
    }
  }

  /// Turns a launcher's profile into the one for this type of ammunition.
  ///
  /// # Arguments
  /// * `kind` - The weapon.
  /// * `profile` - The launcher's profile, which is for the standard type.
  ///
  /// # Returns
  /// The profile to attack with. A standard missile or torpedo's is unchanged,
  /// and so is that of a weapon that launches nothing.
  #[must_use]
  pub fn arm(self, kind: WeaponType, profile: WeaponProfile) -> WeaponProfile {
    if self.is_standard() || profile.salvo.is_none() {
      return profile;
    }
    let rules = self.rules(kind);
    WeaponProfile {
      tl: rules.tl,
      damage_dice: rules.damage_dice,
      damage_factor: rules.factor,
      ap: if self == Warhead::Ion {
        crate::ship::AP_INFINITE
      } else {
        rules.ap
      },
      smart: rules.smart,
      ion: self == Warhead::Ion,
      radiation: self.is_nuclear(),
      ..profile
    }
  }

  /// Works out the Smart trait's DM: the Tech Level of the missile or its
  /// launcher, whichever is higher, less the target's, from 1 to 6 (Core
  /// Rulebook p. 173).
  ///
  /// # Arguments
  /// * `kind` - Missile or torpedo.
  /// * `launcher_tl` - The Tech Level of the ship that launched it.
  /// * `target_tl` - The Tech Level of the ship it hits.
  ///
  /// # Returns
  /// The DM, or 0 for a type without the trait.
  #[must_use]
  pub fn smart_dm(self, kind: WeaponType, launcher_tl: u8, target_tl: u8) -> i32 {
    let rules = self.rules(kind);
    if rules.smart {
      i32::from(rules.tl.max(launcher_tl).saturating_sub(target_tl)).clamp(1, 6)
    } else {
      0
    }
  }

  /// Names a missile or torpedo of this type.
  ///
  /// # Arguments
  /// * `kind` - Missile or torpedo.
  ///
  /// # Returns
  /// The name: "ion missile", or just "missile" for a standard one.
  #[must_use]
  pub fn name(self, kind: WeaponType) -> String {
    let kind = String::from(&kind);
    if self.is_standard() {
      kind
    } else {
      format!("{} {kind}", self.label())
    }
  }

  /// Names the type on its own.
  ///
  /// # Returns
  /// The name in lower case, such as "ion".
  #[must_use]
  pub const fn label(self) -> &'static str {
    match self {
      Warhead::Standard => "standard",
      Warhead::Advanced => "advanced",
      Warhead::LongRange => "long-range",
      Warhead::Ion => "ion",
      Warhead::Nuclear => "nuclear",
      Warhead::BombPumped => "bomb-pumped",
      Warhead::Plasma => "plasma",
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::rules_tables::profile_for;
  use crate::ship::WeaponMount;

  /// The standard type's row matches the launchers' own profiles.
  #[test]
  fn a_standard_warhead_is_what_launchers_already_fire() {
    for kind in [WeaponType::Missile, WeaponType::Torpedo] {
      let profile = profile_for(kind, &WeaponMount::Barbette).unwrap();
      let rules = Warhead::Standard.rules(kind);
      assert_eq!((rules.tl, rules.damage_dice), (profile.tl, profile.damage_dice));
      assert_eq!(rules.smart, profile.smart);
      assert_eq!(Warhead::Standard.arm(kind, profile), profile);
    }
  }

  /// High Guard pp. 38 and 41: dice, multiplier, Thrust and TL of each type.
  #[test]
  fn warheads_match_the_book() {
    let row = |kind, warhead: Warhead| {
      let rules = warhead.rules(kind);
      (rules.tl, rules.thrust, rules.damage_dice, rules.factor)
    };
    assert_eq!(
      MISSILES.map(|warhead| row(WeaponType::Missile, warhead)),
      [
        (7, 10, 4, 1),
        (14, 15, 5, 1),
        (8, 15, 3, 1),
        (12, 12, 2, 5),
        (6, 10, 1, 10)
      ]
    );
    assert_eq!(
      TORPEDOES.map(|warhead| row(WeaponType::Torpedo, warhead)),
      [
        (7, 10, 6, 1),
        (14, 15, 7, 1),
        (9, 10, 4, 10),
        (7, 10, 2, 10),
        (9, 10, 4, 1),
        (12, 10, 1, 10)
      ]
    );
  }

  /// The better of the missile's TL and the ship's counts, from 1 to 6, and
  /// an ion missile has no Smart trait.
  #[test]
  fn the_smart_dm_takes_the_better_tech_level() {
    let missile = WeaponType::Missile;
    assert_eq!(Warhead::Standard.smart_dm(missile, 12, 10), 2);
    assert_eq!(Warhead::Advanced.smart_dm(missile, 12, 10), 4);
    assert_eq!(Warhead::Advanced.smart_dm(missile, 12, 15), 1);
    assert_eq!(Warhead::Standard.smart_dm(missile, 15, 7), 6);
    assert_eq!(Warhead::Ion.smart_dm(missile, 15, 7), 0);
    assert_eq!(Warhead::Ion.smart_dm(WeaponType::Torpedo, 15, 7), 6);
  }
}
