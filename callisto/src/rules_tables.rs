// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::wildcard_enum_match_arm)]

use crate::ship::{CounterMeasures, MountClass, Salvo, Stealth, WeaponProfile, WeaponType, AP_INFINITE};
use crate::ship::{Range, WeaponMount};

/// The Damage Multiple for a mount (High Guard p. 29).
///
/// Applies only to direct-fire weapons, and only *after* armour has been
/// subtracted.  Launchers scale by salvo size instead and never come through
/// here — see [`WeaponProfile::use_multiple`].
#[must_use]
pub const fn damage_multiple(mount: MountClass) -> u32 {
  match mount {
    MountClass::Barbette => 3,
    MountClass::SmallBay => 10,
    MountClass::MediumBay => 20,
    MountClass::LargeBay => 100,
    MountClass::Spinal => 1_000,
    // Turrets and fixed mounts genuinely have no multiple.  A battery shares
    // the identity value because it never rolls damage at all, so this is never
    // consulted for one.
    MountClass::Turret | MountClass::Fixed | MountClass::Battery => 1,
  }
}

/// The Power a single weapon of this kind draws in this mount (High Guard
/// pp. 28-33), or `None` for a pair the book does not sell.
///
/// Per weapon, not per mount: a triple turret of pulse lasers draws three
/// times this. The mount's own draw is [`mount_power`].
#[must_use]
pub fn weapon_power(kind: WeaponType, mount: MountClass) -> Option<u32> {
  use MountClass::{Barbette, Battery, Fixed, LargeBay, MediumBay, SmallBay, Spinal, Turret};
  // A spinal draws its table's Power for every multiple (High Guard p. 35).
  if mount == MountClass::Spinal {
    return spinal_spec(kind).map(|spec| spec.power);
  }
  Some(match kind {
    // Launchers draw nothing in a turret or barbette: the rack is a rack.
    WeaponType::Missile => match mount {
      Turret | Fixed | Barbette => 0,
      SmallBay => 5,
      MediumBay => 10,
      LargeBay => 20,
      Battery | Spinal => return None,
    },
    WeaponType::Torpedo => match mount {
      // A barbette and a small bay happen to draw the same 2.
      Barbette | SmallBay => 2,
      MediumBay => 5,
      LargeBay => 10,
      _ => return None,
    },
    WeaponType::Sand => match mount {
      Turret | Fixed => 0,
      _ => return None,
    },
    WeaponType::Beam => match mount {
      Turret | Fixed => 4,
      Barbette => 12,
      _ => return None,
    },
    WeaponType::Pulse => match mount {
      Turret | Fixed => 4,
      Barbette => 12,
      _ => return None,
    },
    WeaponType::Railgun => match mount {
      Turret | Fixed => 2,
      Barbette => 5,
      SmallBay => 10,
      MediumBay => 15,
      LargeBay => 25,
      Battery | Spinal => return None,
    },
    WeaponType::Fusion => match mount {
      Turret | Fixed => 12,
      Barbette => 20,
      SmallBay => 50,
      MediumBay => 80,
      LargeBay => 100,
      Battery | Spinal => return None,
    },
    WeaponType::Plasma => match mount {
      Turret | Fixed => 6,
      Barbette => 12,
      _ => return None,
    },
    WeaponType::Particle => match mount {
      Turret | Fixed => 8,
      Barbette => 15,
      SmallBay => 30,
      MediumBay => 50,
      LargeBay => 80,
      Battery | Spinal => return None,
    },
    WeaponType::Ion => match mount {
      Barbette => 10,
      SmallBay => 20,
      MediumBay => 30,
      LargeBay => 40,
      _ => return None,
    },
    WeaponType::Meson => match mount {
      SmallBay => 20,
      MediumBay => 30,
      LargeBay => 120,
      _ => return None,
    },
    WeaponType::MassDriver => match mount {
      SmallBay => 15,
      MediumBay => 25,
      LargeBay => 35,
      _ => return None,
    },
    WeaponType::Repulsor => match mount {
      SmallBay => 50,
      MediumBay => 100,
      LargeBay => 200,
      _ => return None,
    },
    // The book prices point-defence batteries by grade rather than by gun.
    // Treated as a battery's draw rather than a weapon's; see `mount_power`.
    WeaponType::PointDefense => 0,
  })
}

/// The Power the mount itself draws, whatever is bolted into it (High Guard
/// p. 28). A turret of any size takes one; a fixed mount takes none; bays and
/// barbettes carry their draw on the weapon.
#[must_use]
pub fn mount_power(mount: MountClass) -> u32 {
  match mount {
    // A point-defence battery is 20 tons of lasers and capacitors; the book
    // gives no separate figure for it, so it draws what a turret does.
    MountClass::Turret | MountClass::Battery => 1,
    _ => 0,
  }
}

/// The stats for a weapon in a given mount, or `None` if the rules do not
/// allow that pairing.
///
/// This is transcribed from the Turret Weapons (p. 28), Barbettes (p. 30) and
/// Small/Medium/Large Bay Weapons (pp. 32-33) tables.  Because a weapon only
/// appears in the tables for mounts it is actually sold in, `None` doubles as
/// the mount-legality rule: there are no laser bays and no meson turrets in
/// High Guard, so those pairings simply have no entry.
///
/// Deliberately a `match` rather than a lookup table: adding a [`WeaponType`]
/// then fails to compile until every mount is considered, instead of silently
/// indexing out of bounds at runtime.
#[must_use]
#[allow(clippy::match_same_arms)]
pub fn weapon_profile(kind: WeaponType, mount: MountClass) -> Option<WeaponProfile> {
  use MountClass::{Barbette, Battery, Fixed, LargeBay, MediumBay, SmallBay, Spinal, Turret};
  type P = WeaponProfile;

  if mount == MountClass::Spinal {
    return spinal_profile(kind);
  }

  Some(match kind {
    // Lasers are turret and barbette weapons only; the book sells no laser bay.
    WeaponType::Beam => match mount {
      Turret | Fixed => P::gun(10, 1, Range::Medium).hit(4),
      Barbette => P::gun(10, 2, Range::Medium).hit(4),
      _ => return None,
    },
    WeaponType::Pulse => match mount {
      Turret | Fixed => P::gun(9, 2, Range::Long).hit(2),
      Barbette => P::gun(9, 3, Range::Long).hit(2),
      _ => return None,
    },
    // Sandcasters roll no damage; combat.rs handles them as a defence.
    WeaponType::Sand => match mount {
      Turret | Fixed => P::special(9, Range::Short),
      _ => return None,
    },
    WeaponType::Missile => match mount {
      Turret => P::launcher(7, 4, Salvo::PerGun),
      Fixed => P::launcher(7, 4, Salvo::Fixed(1)),
      Barbette => P::launcher(7, 4, Salvo::Fixed(5)),
      SmallBay => P::launcher(7, 4, Salvo::Fixed(12)),
      MediumBay => P::launcher(7, 4, Salvo::Fixed(24)),
      LargeBay => P::launcher(7, 4, Salvo::Fixed(120)),
      Battery | Spinal => return None,
    },
    // Torpedoes are treated in every way like missiles but hit far harder, and
    // are too large to fit a turret.  The barbette holds three and fires one at
    // a time, keeping it below a small bay's salvo of three.
    WeaponType::Torpedo => match mount {
      Barbette => P::launcher(7, 6, Salvo::Fixed(1)),
      SmallBay => P::launcher(7, 6, Salvo::Fixed(3)),
      MediumBay => P::launcher(7, 6, Salvo::Fixed(6)),
      LargeBay => P::launcher(7, 6, Salvo::Fixed(30)),
      _ => return None,
    },
    WeaponType::Particle => match mount {
      Turret | Fixed => P::gun(12, 3, Range::VeryLong).rad(),
      Barbette => P::gun(11, 4, Range::VeryLong).rad(),
      SmallBay => P::gun(11, 6, Range::VeryLong).rad(),
      MediumBay => P::gun(12, 8, Range::VeryLong).rad(),
      // Distant in the book; the HG FAQ (p. 1, "Large Bay Weapons Table")
      // changes it to Very Long.
      LargeBay => P::gun(13, 10, Range::VeryLong).rad(),
      Battery | Spinal => return None,
    },
    WeaponType::Fusion => match mount {
      Turret | Fixed => P::gun(14, 4, Range::Medium).rad(),
      Barbette => P::gun(12, 5, Range::Medium).ap(3).rad(),
      SmallBay => P::gun(12, 6, Range::Medium).ap(6).rad(),
      MediumBay => P::gun(12, 7, Range::Medium).ap(6).rad(),
      LargeBay => P::gun(12, 10, Range::Long).ap(8).rad(),
      Battery | Spinal => return None,
    },
    WeaponType::Plasma => match mount {
      Turret | Fixed => P::gun(11, 3, Range::Medium),
      Barbette => P::gun(11, 4, Range::Medium).ap(2),
      _ => return None,
    },
    WeaponType::Railgun => match mount {
      Turret | Fixed => P::gun(10, 2, Range::Short).ap(4),
      Barbette => P::gun(10, 3, Range::Medium).ap(5),
      SmallBay => P::gun(10, 3, Range::Short).ap(10),
      MediumBay => P::gun(10, 5, Range::Short).ap(10),
      LargeBay => P::gun(10, 6, Range::Medium).ap(10),
      Battery | Spinal => return None,
    },
    // Meson guns are bay-and-up weapons that ignore armour outright.
    WeaponType::Meson => match mount {
      SmallBay => P::gun(11, 5, Range::Long).ap(AP_INFINITE).rad(),
      MediumBay => P::gun(12, 6, Range::Long).ap(AP_INFINITE).rad(),
      LargeBay => P::gun(13, 6, Range::Long).ap(AP_INFINITE).rad(),
      _ => return None,
    },
    // Mass drivers are bombardment weapons, all but useless against anything
    // that can manoeuvre (High Guard pp. 30, 32-33).
    WeaponType::MassDriver => match mount {
      SmallBay => P::gun(8, 3, Range::Short).bombardment(),
      MediumBay => P::gun(8, 4, Range::Short).bombardment(),
      LargeBay => P::gun(8, 6, Range::Medium).bombardment(),
      _ => return None,
    },
    // The book gives repulsors "Special" damage: they deflect rather than
    // destroy.  A repulsor never attacks; on point defence it removes 1D x
    // Effect missiles, x2 for a medium bay and x5 for a large one (see
    // `roll_repulsor` in combat.rs).  The tractor-beam use is not modelled.
    WeaponType::Repulsor => match mount {
      SmallBay => P::special(15, Range::Short),
      MediumBay => P::special(14, Range::Short),
      LargeBay => P::special(13, Range::Short),
      _ => return None,
    },
    // Ion cannons are barbette-and-bay weapons.  They take the ordinary Damage
    // Multiple -- the book's fleet-scale Ion table (p. 132) lists 75 / 200 /
    // 500 / 3,500 for barbette / small / medium / large, which is exactly these
    // dice times the multiples, so the two scales agree.
    WeaponType::Ion => match mount {
      Barbette => P::gun(12, 7, Range::Medium).ion(),
      SmallBay => P::gun(12, 6, Range::Medium).ion(),
      MediumBay => P::gun(12, 8, Range::Medium).ion(),
      LargeBay => P::gun(12, 10, Range::Long).ion(),
      _ => return None,
    },
    // A battery is not a gun.  It has no attack roll, no damage and no range
    // band; the profile exists only so that the legality matrix knows a
    // point-defence battery goes in a Battery mount and nowhere else -- and,
    // just as importantly, that nothing else goes in a Battery.  Its actual
    // effect is `battery_intercept_dice` in combat.rs.
    WeaponType::PointDefense => match mount {
      Battery => P::special(10, Range::Short),
      _ => return None,
    },
  })
}

/// Convenience wrapper for the common case of holding a real [`WeaponMount`].
///
/// A spinal mount's dice are its table's per multiple, times the multiple
/// (High Guard p. 35): a 3× meson is 18D.
#[must_use]
pub fn profile_for(kind: WeaponType, mount: &WeaponMount) -> Option<WeaponProfile> {
  let profile = weapon_profile(kind, MountClass::from(mount))?;
  Some(match mount.spinal_multiple() {
    Some(multiple) => WeaponProfile {
      damage_dice: profile.damage_dice.saturating_mul(multiple),
      ..profile
    },
    None => profile,
  })
}

/// One row of the Spinal Mount Weapons table (High Guard p. 35).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpinalSpec {
  /// The weapon's Tech Level, where its Base Size is the smallest it comes.
  pub tl: u8,
  /// Tons a multiple at that TL.
  pub base_tons: u32,
  /// Power drawn per multiple.
  pub power: u32,
  /// Damage dice per multiple.
  pub dice: u8,
  /// Millions of credits per multiple.
  pub cost_mcr: u32,
  /// The largest mount, in tons.
  pub max_tons: u32,
}

/// The Spinal Mount Weapons table (High Guard p. 35), or `None` for a weapon
/// that comes in no spinal mount.
#[must_use]
pub fn spinal_spec(kind: WeaponType) -> Option<SpinalSpec> {
  let spec = |tl, base_tons, power, dice, cost_mcr, max_tons| SpinalSpec {
    tl,
    base_tons,
    power,
    dice,
    cost_mcr,
    max_tons,
  };
  Some(match kind {
    WeaponType::MassDriver => spec(10, 5_000, 250, 4, 1_500, 100_000),
    WeaponType::Meson => spec(12, 7_500, 1_000, 6, 2_000, 75_000),
    WeaponType::Particle => spec(11, 3_500, 1_000, 8, 1_000, 28_000),
    WeaponType::Railgun => spec(10, 3_500, 500, 4, 500, 21_000),
    _ => return None,
  })
}

/// A spinal mount at a multiple of one: its range and traits, and its dice
/// per multiple (High Guard pp. 35-36).
fn spinal_profile(kind: WeaponType) -> Option<WeaponProfile> {
  type P = WeaponProfile;
  let spec = spinal_spec(kind)?;
  Some(match kind {
    WeaponType::MassDriver => P::gun(spec.tl, spec.dice, Range::Short).ap(15).bombardment(),
    // "Meson spinal mounts ignore all armour and radiation shielding".
    WeaponType::Meson => P::gun(spec.tl, spec.dice, Range::Long).ap(AP_INFINITE).rad(),
    // "Reduced by 3% per point of armour ... before applying the Damage
    // Multiple" (p. 36).
    WeaponType::Particle => P::gun(spec.tl, spec.dice, Range::VeryLong).rad().armour_percent(3),
    // 2% a point, after its AP 20 (see `WeaponProfile::armour_through`).
    WeaponType::Railgun => P::gun(spec.tl, spec.dice, Range::Medium).ap(20).armour_percent(2),
    _ => return None,
  })
}

/// The Spinal Mounts Improvement table (High Guard p. 35): the percentage of
/// its tons, and of its cost, a spinal takes at `levels` TL above its own.
/// Three levels is the most the table gives, and further ones buy nothing.
#[must_use]
pub const fn spinal_improvement(levels: u8) -> (u32, u32) {
  match levels {
    0 => (100, 100),
    1 => (90, 110),
    2 => (85, 120),
    _ => (80, 130),
  }
}

/// A spinal mount's tonnage: its Base Size times its multiple, less the
/// improvement for building it above the weapon's TL (High Guard p. 35).
/// `None` for a weapon with no spinal mount, or a TL below the weapon's.
///
/// A TL15 meson at 3× is 3 × 7,500 × 80% = 18,000 tons, the Wind-class's
/// (High Guard p. 266); a TL14 particle at 1× is 2,800, the Ghalalk's (p. 243).
#[must_use]
pub fn spinal_tons(kind: WeaponType, multiple: u8, tl: u8) -> Option<u32> {
  let spec = spinal_spec(kind)?;
  let levels = tl.checked_sub(spec.tl)?;
  let (tons, _) = spinal_improvement(levels);
  Some(spec.base_tons * u32::from(multiple) * tons / 100)
}

/// What is wrong with a spinal mount on a hull of `displacement` tons built
/// at `design_tl`, if anything: a weapon with no spinal mount, a TL below
/// the weapon's, or a mount over its type's largest or over half the hull
/// (High Guard pp. 34-35). `None` for a sound spinal, or for any other mount.
#[must_use]
pub fn spinal_problem(weapon: &crate::ship::Weapon, displacement: u32, design_tl: u8) -> Option<String> {
  let WeaponMount::Spinal { multiple, tl } = weapon.mount else {
    return None;
  };
  let kind = weapon.primary_kind();
  let name = crate::ship::spinal_name(kind);
  let Some(spec) = spinal_spec(kind) else {
    return Some(format!("{} cannot be a spinal mount.", String::from(&kind)));
  };
  if weapon.guns.len() != 1 || weapon.mounts() != 1 {
    return Some(format!("A {name} is one weapon, never several or a battery."));
  }
  if multiple == 0 {
    return Some(format!("A {name} is at least one multiple of its Base Size."));
  }
  let tl = tl.unwrap_or(design_tl);
  let Some(tons) = spinal_tons(kind, multiple, tl) else {
    return Some(format!("A {name} needs TL{}; this one is TL{tl}.", spec.tl));
  };
  if tons > spec.max_tons {
    return Some(format!(
      "A {multiple}× {name} at TL{tl} is {tons} tons, over the largest of {} tons.",
      spec.max_tons
    ));
  }
  if u64::from(tons) * 2 > u64::from(displacement) {
    return Some(format!(
      "A {multiple}× {name} at TL{tl} is {tons} tons, more than half of a {displacement}-ton hull."
    ));
  }
  None
}

/// The Hardpoints a spinal mount takes: one per 100 tons, rounding up
/// (High Guard p. 34).
#[cfg(test)]
#[must_use]
pub fn spinal_hardpoints(tons: u32) -> u32 {
  tons.div_ceil(100)
}

/// The spinal's DM against a target of `tons`: DM-4 at 10,000 tons or less
/// and DM-8 at 5,000 or less (High Guard p. 34). `None` under 2,000 tons,
/// which "cannot attack targets of less than 2,000 tons unless they are
/// stationary"; such a target takes the DM-8 when it is.
#[must_use]
pub fn spinal_size_dm(tons: u32) -> Option<i32> {
  match tons {
    0..2_000 => None,
    2_000..=5_000 => Some(-8),
    5_001..=10_000 => Some(-4),
    _ => Some(0),
  }
}

/// Where in the Short band a shot is, for the spinal's close-range DMs. The
/// CRB's own bands: Adjacent under 1 km, Close to 10 km, Short beyond.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortBand {
  Adjacent,
  Close,
  Short,
}

impl ShortBand {
  /// The part of the Short band `distance` metres falls in.
  #[must_use]
  pub const fn of(distance: u32) -> Self {
    match distance {
      0..1_000 => ShortBand::Adjacent,
      1_000..=10_000 => ShortBand::Close,
      _ => ShortBand::Short,
    }
  }
}

/// Spinal Weapon Range Adjustments (High Guard p. 35): the DM a spinal on a
/// ship of `attacker_tons` takes at Adjacent, Close and Short, growing with
/// the attacker's size. The table's columns meet at 50,000 tons, which is
/// read as the lower column's, and at 250,000, the "50,000-250,000" column's.
#[must_use]
pub const fn spinal_range_dm(attacker_tons: u32, band: ShortBand) -> i32 {
  let column = match attacker_tons {
    0..10_000 => 0,
    10_000..=50_000 => 1,
    50_001..=250_000 => 2,
    _ => 3,
  };
  let row = match band {
    ShortBand::Adjacent => [-4, -6, -8, -10],
    ShortBand::Close => [-2, -4, -6, -8],
    ShortBand::Short => [-1, -2, -4, -6],
  };
  row[column]
}

// Range bands for Short, Medium, Long, Very Long
pub const RANGE_BANDS: [u32; 4] = [1_250_000, 10_000_000, 25_000_000, 50_000_000];

// One more than the number of range bands to handle Distant
pub const RANGE_MOD: [i32; 5] = [1, 0, -2, -4, -6];

// DM to sensor checks based on sensor quality
pub const SENSOR_QUALITY_MOD: [i16; 5] = [-4, -2, 0, 1, 2];

// DM to sensor checks based on stealth
pub fn stealth_mod(stealth: Option<Stealth>) -> i16 {
  match stealth {
    None => 0,
    Some(stealth) => STEALTH_MOD[stealth as usize],
  }
}
// Use this locally only.
const STEALTH_MOD: [i16; 4] = [-2, -2, -4, -6];

/// Total DM applied to an Electronics (sensors) check made by an observer at
/// `observer_tl` against a target at `target_tl` carrying `target_stealth`.
///
/// This combines two rules that High Guard keeps separate, and that were
/// previously conflated into a single clamped term:
///
/// * **Initial Detection (p. 76) and Stealthed Ships (p. 77):** "TL difference
///   between ships: +1 per higher TL", with the worked example "A TL15 ship
///   receives DM+3 to detect a TL12 ship". This is a bonus for the
///   better-teched *observer*, and it applies whether or not the target has
///   stealth. Facing a higher-TL ship carries no matching penalty here.
/// * **Stealth Types (p. 14):** the coating's own DM-2/-4/-6, plus "an
///   additional DM-1 for every Tech Level the ship is higher than the sensors
///   trying to locate it". Both are penalties, and both apply only to a target
///   that actually has stealth.
///
/// The two TL terms are mutually exclusive: at most one of them is non-zero for
/// any given pair, so a stealthed target reduces to `delta + grade` while a
/// plain target reduces to `max(0, delta)`.
#[must_use]
pub fn detection_modifiers(observer_tl: u8, target_tl: u8, target_stealth: Option<Stealth>) -> i16 {
  detection_modifier_terms(observer_tl, target_tl, target_stealth)
    .iter()
    .map(|(_, value)| value)
    .sum()
}

/// The same modifiers, itemised, so a check can show its working.
///
/// A detection DM is the sum of eight or so terms and reaches a player as one
/// number, which cannot be checked: a net DM+9 against an Advanced-stealth hull
/// three TLs up looks impossible until you can see the target was under 5G
/// thrust, lit up, shooting, and streaming heat from its criticals.
///
/// Zero terms are dropped by the caller, so a quiet target stays short.
#[must_use]
pub fn detection_modifier_terms(
  observer_tl: u8, target_tl: u8, target_stealth: Option<Stealth>,
) -> Vec<(&'static str, i16)> {
  let delta = i16::from(observer_tl) - i16::from(target_tl);
  let mut terms = vec![("TL", delta.max(0))];
  if target_stealth.is_some() {
    terms.push(("stealth", stealth_mod(target_stealth)));
    // DM-1 per TL the target is above the observer, and only for a stealthed
    // hull -- a plain target gets no benefit from being built further ahead.
    terms.push(("stealth TL", delta.min(0)));
  }
  terms
}

/// Target-side DMs for a sensor check: how loud the ship being looked for is.
///
/// See [`Emissions`] for the fields; [`Emissions::detection_dm`] sums them.
///
/// High Guard prints these as two tables — Initial Detection (p. 76) and
/// Stealthed Ships (p. 77) — but they are one model written twice. Four rows
/// are word-for-word identical between them, including the same worked example.
/// The rows that differ do so only because of *when* each table is used: the
/// first describes an approach, where nobody is shooting yet and nothing has
/// taken a critical, and the second describes a ship that has already gone
/// dark, so its power plant is off by assumption.
///
/// The book itself collapses them when describing the same situation in prose,
/// listing the giveaways as one set: a powered-down ship stays hidden "until
/// they reveal themselves with a tell-tale sign: use of active sensors,
/// transponder, manoeuvre drives or firing a weapon, just to name a few."
///
/// Callisto is always in the moment where any of it can happen, so it uses the
/// union, and the rows stack — a ship that is both lit up and shooting is
/// easier to find than one doing only one of those:
///
/// * running active sensors, +2
/// * operating its manoeuvre drive, +1 per G of thrust
/// * operating its power plant, +1
/// * fired weapons this round, +2
/// * damaged and emitting heat, +1 per Severity
/// * transmitting — transponder or radio comms — +6
///
/// The transponder and comms rows are one flag: the book prints them as a
/// single row, and they are the same emission to anyone listening.
/// The tech-level and stealth rows live in [`detection_modifiers`], because
/// they depend on both ships rather than just the target.
/// What a ship is doing that someone hunting it could notice.
///
/// Grouped rather than passed as a row of loose booleans, which is both easier
/// to read at the call site and keeps the fields named where they are set.
/// The bools are genuinely independent rows of a rules table rather than a
/// state machine wanting an enum, so the lint against several of them does not
/// apply here.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy)]
pub struct Emissions {
  /// Running active radar/lidar.
  pub active_sensors: bool,
  /// Thrust being applied, in whole G.
  pub thrust_g: u8,
  /// Power plant at minimum level or higher, which is any functioning ship.
  pub power_plant: bool,
  /// Fired any weapon this round.
  pub fired_weapons: bool,
  /// Total severity of criticals taken, which shows up as heat.
  pub crit_severity: u16,
  /// Radiating on RF: transponder, radio comms, or both.
  pub transmitting: bool,
}

impl Emissions {
  /// The DM this ship's behaviour gives to anyone making a sensor check
  /// against it. Rows stack.
  #[must_use]
  /// The net DM. Production reads [`Self::detection_terms`] so it can report
  /// the breakdown; this stays for tests that only assert the total.
  #[cfg(test)]
  pub fn detection_dm(self) -> i16 {
    self.detection_terms().iter().map(|(_, value)| value).sum()
  }

  /// The same rows, itemised and named, so a check can show its working.
  #[must_use]
  pub fn detection_terms(self) -> Vec<(&'static str, i16)> {
    vec![
      ("active sensors", i16::from(self.active_sensors) * 2),
      ("thrust", i16::from(self.thrust_g)),
      ("power plant", i16::from(self.power_plant)),
      ("firing", i16::from(self.fired_weapons) * 2),
      ("damage heat", i16::try_from(self.crit_severity).unwrap_or(i16::MAX)),
      ("transmitting", i16::from(self.transmitting) * 6),
    ]
  }
}

pub fn countermeasures_mod(countermeasures: Option<CounterMeasures>) -> i16 {
  match countermeasures {
    None => 0,
    Some(CounterMeasures::Standard) => 2,
    Some(CounterMeasures::Military) => 4,
  }
}

// --- Large ships ----------------------------------------------------------

/// A capital ship, as High Guard p. 5 defines one: over 5,000 tons. The
/// large-ship critical tables (HG p. 27) apply to a target this size.
#[must_use]
pub const fn is_capital(tons: u32) -> bool {
  tons > 5_000
}

/// Whether a hull of `target_tons` shrugs off a primary critical from a
/// weapon in `mount` (High Guard p. 27): over 2,000 tons criticals from
/// turrets and barbettes are ignored; over 10,000, all but medium and large
/// bays and spinals; over 100,000, all but large bays and spinals. "Spinal
/// mount weapons can always (and will!) cause critical hits", and exactly
/// 2,000 tons is not larger than 2,000. Sustained damage never comes here.
#[must_use]
pub const fn ignores_primary_critical(target_tons: u32, mount: MountClass) -> bool {
  match mount {
    MountClass::Spinal | MountClass::LargeBay => false,
    MountClass::MediumBay => target_tons > 100_000,
    MountClass::Turret | MountClass::Barbette => target_tons > 2_000,
    MountClass::Fixed | MountClass::SmallBay | MountClass::Battery => target_tons > 10_000,
  }
}

/// The Hull points High Guard p. 10 gives a hull of `tons` before any
/// configuration or reinforcement: one per 2.5 tons, per 2 from 25,000 and
/// per 1.5 from 100,000, rounded down as the book's printed designs round it.
#[must_use]
pub const fn base_hull_points(tons: u32) -> u32 {
  match tons {
    0..25_000 => tons * 2 / 5,
    25_000..100_000 => tons / 2,
    _ => tons * 2 / 3,
  }
}

/// The base Hull rounded up instead, as the design sheet the user's table
/// builds with rounds it: a 16-ton hull has 7, not 6.
#[must_use]
pub fn base_hull_points_rounded_up(tons: u32) -> u32 {
  let tons = u64::from(tons);
  let points = match tons {
    0..25_000 => (tons * 2).div_ceil(5),
    25_000..100_000 => tons.div_ceil(2),
    _ => (tons * 2).div_ceil(3),
  };
  u32::try_from(points).unwrap_or(u32::MAX)
}

/// The Hull figures a hull of `tons` may have: the base (p. 10) under each
/// legal combination of configuration (p. 11: dispersed -10%, planetoid
/// +25%, buffered planetoid +50%) and reinforced or light (p. 12: +10%,
/// -10%), rounded down as High Guard's printed designs are (the Torpedo
/// Boat's reinforced 70 tons is 30.8, printed 30) or rounded up at each step
/// as the design sheet does (a reinforced 20-ton fighter is 8.8, so 9). A
/// design states no configuration, so a stated hull is checked against every
/// one of them.
#[must_use]
pub fn hull_points_options(tons: u32) -> Vec<u32> {
  let down = u64::from(base_hull_points(tons));
  let up = u64::from(base_hull_points_rounded_up(tons));
  // Configuration times reinforcement, in percent.
  let percents = [100, 110, 90, 99, 81, 125, 150, 165, 135];
  let mut options: Vec<u32> = percents
    .iter()
    .map(|percent| down * percent / 100)
    .chain(percents.iter().map(|percent| (up * percent).div_ceil(100)))
    .map(|points| u32::try_from(points).unwrap_or(u32::MAX))
    .collect();
  options.sort_unstable();
  options.dedup();
  options
}

/// Why a design's stated `hull` is not one High Guard's formula gives a
/// hull of `tons`, or `None` when it is one of them.
#[must_use]
pub fn hull_points_note(tons: u32, hull: u32) -> Option<String> {
  let options = hull_points_options(tons);
  (!options.contains(&hull)).then(|| {
    format!(
      "hull {hull} is not High Guard's figure for {tons} tons: {} base, {} to {} with configuration and reinforcement",
      base_hull_points(tons),
      options.iter().min().copied().unwrap_or(0),
      options.iter().max().copied().unwrap_or(0)
    )
  })
}

/// How many sensor operators a ship of `tons` has on duty for Electronic
/// Warfare: "one on-duty sensor operator for every full 7,500 tons" (High
/// Guard p. 34), and never fewer than one.
#[must_use]
pub fn jam_operators(tons: u32) -> u16 {
  u16::try_from(tons / 7_500).unwrap_or(u16::MAX).max(1)
}

/// The percentage of crew a Crew critical kills or disables on a large ship
/// (Crew Critical Hit Severity, High Guard p. 27), by severity 1-6.
#[must_use]
pub const fn crew_crit_percent(severity: u8) -> u8 {
  match severity {
    0 | 1 => 1,
    2 => 5,
    3 => 10,
    4 => 15,
    5 => 20,
    _ => 25,
  }
}

/// The DM a large ship's crew losses put on every check it makes (High Guard
/// p. 27): DM-1 "unless crew restored above 90%" of the complement, DM-2
/// unless above 70% and DM-4 unless above 25%. Read as the book words it,
/// so a severity-3 hit's 10% leaves the crew at 90% and under its DM-1;
/// the worst that applies, not a sum.
#[must_use]
pub const fn crew_loss_dm(current: u32, complement: u32) -> i16 {
  if complement == 0 {
    return 0;
  }
  let (current, complement) = (current as u64 * 100, complement as u64);
  if current <= 25 * complement {
    -4
  } else if current <= 70 * complement {
    -2
  } else if current <= 90 * complement {
    -1
  } else {
    0
  }
}

/// The DM radiation puts on everything a ship does (High Guard p. 31): DM-1
/// for every 10% of Hull lost to Radiation weapons, or every 40% with
/// radiation shielding -- which meson weapons ignore. `other` is the hull
/// lost to the radiation weapons shielding would stop, `meson` to mesons.
#[must_use]
pub fn radiation_dm(max_hull: u32, other: u32, meson: u32, shielded: bool) -> i16 {
  if max_hull == 0 {
    return 0;
  }
  let (max_hull, other, meson) = (u64::from(max_hull), u64::from(other), u64::from(meson));
  let steps = if shielded {
    other * 10 / (4 * max_hull) + meson * 10 / max_hull
  } else {
    (other + meson) * 10 / max_hull
  };
  i16::try_from(steps).map_or(i16::MIN, |steps| -steps)
}

/// A row of the Cargo and Weapons Critical Hit Severity table (High Guard
/// p. 27): what fraction of the system is lost, and whether for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemLoss {
  /// This percentage disabled, repairable.
  Disabled(u8),
  /// This percentage destroyed.
  Destroyed(u8),
  /// Everything left destroyed; `hull` is whether the Hull's severity also
  /// rises by one.
  AllDestroyed { hull: bool },
}

impl SystemLoss {
  /// How many of `remaining` this takes, never fewer than one while any are
  /// left: a critical that landed did something.
  #[must_use]
  pub fn of(self, remaining: u16) -> u16 {
    let percent = match self {
      SystemLoss::Disabled(percent) | SystemLoss::Destroyed(percent) => u32::from(percent),
      SystemLoss::AllDestroyed { .. } => 100,
    };
    let lost = u16::try_from((u32::from(remaining) * percent).div_ceil(100)).unwrap_or(u16::MAX);
    lost.max(1).min(remaining)
  }
}

/// Roll the Cargo and Weapons Critical Hit Severity table (High Guard
/// p. 27) at `severity`: 2D% disabled, D3 x 10% disabled, 1D x 10%
/// destroyed, all destroyed, and all destroyed with Hull severity +1 at 5
/// and 6. `d6` rolls one die.
pub fn system_loss(severity: u8, mut d6: impl FnMut() -> u8) -> SystemLoss {
  match severity {
    0 | 1 => SystemLoss::Disabled(d6() + d6()),
    2 => SystemLoss::Disabled(10 * d6().div_ceil(2)),
    3 => SystemLoss::Destroyed(10 * d6()),
    4 => SystemLoss::AllDestroyed { hull: false },
    _ => SystemLoss::AllDestroyed { hull: true },
  }
}

/// What a Cargo critical on a ship over 5,000 tons lands on, from the D6
/// table High Guard p. 27 gives as its example for a large military carrier:
/// 1-2 fighters, 3 other small craft, 4 the frozen watch, 5-6 cargo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CargoHit {
  Fighters,
  SmallCraft,
  FrozenWatch,
  Cargo,
}

impl CargoHit {
  /// The row a roll of `d6` lands on.
  #[must_use]
  pub const fn of(d6: u8) -> Self {
    match d6 {
      0..=2 => CargoHit::Fighters,
      3 => CargoHit::SmallCraft,
      4 => CargoHit::FrozenWatch,
      _ => CargoHit::Cargo,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::ship::BaySize;
  use crate::warhead::Warhead;
  use strum::IntoEnumIterator;

  // Derived from the enums rather than written out, so a new weapon or mount
  // cannot quietly escape the checks below.  These arrays used to be
  // hand-maintained, and an ion cannon added to `weapon_profile` went missing
  // from the generated frontend matrix without a single test noticing --
  // because the generator and the checked-in file were both walking the same
  // incomplete list.
  fn all_weapons() -> impl Iterator<Item = WeaponType> {
    WeaponType::iter()
  }

  fn all_mounts() -> impl Iterator<Item = MountClass> {
    MountClass::iter()
  }

  /// A weapon scales by damage multiple *or* by salvo size, never both and
  /// never neither-when-it-should.  This is the invariant that keeps bay
  /// missiles from being counted twice.
  #[test]
  fn multiple_and_salvo_are_mutually_exclusive() {
    for kind in all_weapons() {
      for mount in all_mounts() {
        let Some(profile) = weapon_profile(kind, mount) else {
          continue;
        };
        assert!(
          !(profile.use_multiple && profile.salvo.is_some()),
          "{kind:?} in {mount:?} both takes a damage multiple and launches a salvo"
        );
      }
    }
  }

  /// Launchers carry the Smart trait and have no range limit; direct-fire
  /// weapons have a range band.
  #[test]
  fn launchers_are_smart_and_unlimited_in_range() {
    for kind in all_weapons() {
      for mount in all_mounts() {
        let Some(profile) = weapon_profile(kind, mount) else {
          continue;
        };
        if profile.salvo.is_some() {
          assert!(profile.smart, "{kind:?} in {mount:?} launches but is not Smart");
          assert!(
            profile.max_range.is_none(),
            "{kind:?} in {mount:?} launches but has a range limit"
          );
        }
      }
    }
  }

  /// High Guard sells no torpedo turret, and no meson, mass driver or repulsor
  /// outside a bay.  These are the pairings the Add Ship editor must refuse.
  #[test]
  fn illegal_mounts_have_no_profile() {
    assert!(weapon_profile(WeaponType::Torpedo, MountClass::Turret).is_none());
    assert!(weapon_profile(WeaponType::Torpedo, MountClass::Fixed).is_none());
    for mount in [MountClass::Turret, MountClass::Fixed, MountClass::Barbette] {
      for kind in [WeaponType::Meson, WeaponType::MassDriver, WeaponType::Repulsor] {
        assert!(
          weapon_profile(kind, mount).is_none(),
          "{kind:?} should not be mountable as {mount:?}"
        );
      }
    }
    // There are no laser bays in the book.
    for kind in [WeaponType::Beam, WeaponType::Pulse, WeaponType::Sand] {
      assert!(weapon_profile(kind, MountClass::LargeBay).is_none());
    }
  }

  /// Spot-check the transcription against the printed tables.
  #[test]
  fn profiles_match_the_book() {
    // Turret Weapons, p. 28.
    let beam = weapon_profile(WeaponType::Beam, MountClass::Turret).unwrap();
    assert_eq!((beam.damage_dice, beam.hit_mod), (1, 4));
    let railgun = weapon_profile(WeaponType::Railgun, MountClass::Turret).unwrap();
    assert_eq!((railgun.damage_dice, railgun.ap), (2, 4));

    // Barbettes, p. 30: a railgun reaches further from a barbette than a turret.
    let railgun_barbette = weapon_profile(WeaponType::Railgun, MountClass::Barbette).unwrap();
    assert_eq!(railgun_barbette.max_range, Some(Range::Medium));
    assert_eq!(
      weapon_profile(WeaponType::Railgun, MountClass::Turret).unwrap().max_range,
      Some(Range::Short)
    );

    // Bay Weapons, pp. 32-33.
    let meson = weapon_profile(WeaponType::Meson, MountClass::MediumBay).unwrap();
    assert_eq!((meson.damage_dice, meson.ap), (6, AP_INFINITE));
    // The book's Distant for a large particle bay is Very Long by the HG FAQ
    // (p. 1), the same as every other particle mount.
    assert_eq!(
      weapon_profile(WeaponType::Particle, MountClass::LargeBay).unwrap().max_range,
      Some(Range::VeryLong)
    );
    // A large ion bay (p. 33) reaches a band further than the smaller two.
    let ion_range = |mount| weapon_profile(WeaponType::Ion, mount).unwrap().max_range;
    assert_eq!(ion_range(MountClass::SmallBay), Some(Range::Medium));
    assert_eq!(ion_range(MountClass::MediumBay), Some(Range::Medium));
    assert_eq!(ion_range(MountClass::LargeBay), Some(Range::Long));
  }

  /// Salvo sizes, p. 30 (barbettes) and pp. 32-33 (bays).  A torpedo barbette
  /// fires one at a time, keeping it below a small bay's three.
  #[test]
  fn salvo_sizes_match_the_book() {
    let salvo = |kind, mount| weapon_profile(kind, mount).unwrap().salvo.unwrap();
    assert_eq!(salvo(WeaponType::Missile, MountClass::Barbette), Salvo::Fixed(5));
    assert_eq!(salvo(WeaponType::Missile, MountClass::LargeBay), Salvo::Fixed(120));
    assert_eq!(salvo(WeaponType::Missile, MountClass::Turret), Salvo::PerGun);
    assert_eq!(salvo(WeaponType::Torpedo, MountClass::Barbette), Salvo::Fixed(1));
    assert_eq!(salvo(WeaponType::Torpedo, MountClass::SmallBay), Salvo::Fixed(3));
    assert_eq!(salvo(WeaponType::Torpedo, MountClass::LargeBay), Salvo::Fixed(30));
  }

  #[test]
  fn damage_multiples_match_the_book() {
    assert_eq!(damage_multiple(MountClass::Turret), 1);
    assert_eq!(damage_multiple(MountClass::Fixed), 1);
    assert_eq!(damage_multiple(MountClass::Barbette), 3);
    assert_eq!(damage_multiple(MountClass::SmallBay), 10);
    assert_eq!(damage_multiple(MountClass::MediumBay), 20);
    assert_eq!(damage_multiple(MountClass::LargeBay), 100);
  }

  /// `MountClass` must agree with the real mount it came from.
  #[test]
  fn mount_class_collapses_turret_size() {
    assert_eq!(MountClass::from(&WeaponMount::Turret), MountClass::Turret);
    assert_eq!(MountClass::from(&WeaponMount::Bay(BaySize::Large)), MountClass::LargeBay);
    assert_eq!(MountClass::from(&WeaponMount::FixedMount), MountClass::Fixed);
  }

  /// The name the generated frontend file gives a mount class.
  fn mount_key(mount: MountClass) -> &'static str {
    match mount {
      MountClass::Turret => "Turret",
      MountClass::Fixed => "Fixed",
      MountClass::Barbette => "Barbette",
      MountClass::SmallBay => "SmallBay",
      MountClass::MediumBay => "MediumBay",
      MountClass::LargeBay => "LargeBay",
      MountClass::Battery => "Battery",
      MountClass::Spinal => "Spinal",
    }
  }

  /// One weapon in one mount, as the frontend reads it.
  ///
  /// The profile is taken apart field by field, so a field added to
  /// [`WeaponProfile`] fails to compile here until someone decides how the
  /// frontend should see it.
  fn frontend_profile(kind: WeaponType, mount: MountClass, profile: WeaponProfile) -> serde_json::Value {
    let WeaponProfile {
      tl,
      damage_dice,
      // Only a missile or torpedo that isn't standard has one, and these are
      // the profiles for standard ones.
      damage_factor: _,
      hit_mod,
      max_range,
      ap,
      radiation,
      smart,
      use_multiple,
      salvo,
      ion,
      armour_percent,
      bombardment,
    } = profile;
    serde_json::json!({
      "power": weapon_power(kind, mount),
      "tl": tl,
      "damageDice": damage_dice,
      "damageMultiple": if use_multiple { damage_multiple(mount) } else { 1 },
      "hitMod": hit_mod,
      "maxRange": max_range.map(|range| range.to_string()),
      "salvo": salvo.map(|salvo| match salvo {
        Salvo::PerGun => serde_json::json!("perGun"),
        Salvo::Fixed(count) => serde_json::json!(count),
      }),
      "ap": if ap == AP_INFINITE { serde_json::json!("all") } else { serde_json::json!(ap) },
      "armourPercent": armour_percent,
      "radiation": radiation,
      "smart": smart,
      "ion": ion,
      "bombardment": bombardment,
    })
  }

  /// The body of `weaponRules.json`: every table above that the frontend
  /// needs, one row to a line so that a rule change reads as a short diff.
  fn frontend_weapon_rules() -> String {
    // A JSON object with each value on its own line, at `indent` spaces.
    fn object(indent: usize, entries: &[(String, String)]) -> String {
      let pad = " ".repeat(indent);
      let lines: Vec<String> = entries
        .iter()
        .map(|(key, value)| format!("{pad}  \"{key}\": {value}"))
        .collect();
      format!("{{\n{}\n{pad}}}", lines.join(",\n"))
    }

    let bands: Vec<_> = RANGE_MOD
      .iter()
      .enumerate()
      .map(|(index, dm)| {
        let band = Range::from_repr(index).expect("a band for every range DM");
        // Distant has no outer edge.
        let edge = RANGE_BANDS.get(index);
        (
          band.to_string(),
          serde_json::json!({"metres": edge, "attackDm": dm}).to_string(),
        )
      })
      .collect();
    let mounts: Vec<_> = all_mounts()
      .map(|mount| (mount_key(mount).to_string(), mount_power(mount).to_string()))
      .collect();
    let weapons: Vec<_> = all_weapons()
      .map(|kind| {
        let rows: Vec<_> = all_mounts()
          .filter_map(|mount| {
            let profile = weapon_profile(kind, mount)?;
            Some((mount_key(mount).to_string(), frontend_profile(kind, mount, profile).to_string()))
          })
          .collect();
        (format!("{kind:?}"), object(4, &rows))
      })
      .collect();
    let spinals: Vec<_> = all_weapons()
      .filter_map(|kind| {
        let SpinalSpec {
          tl,
          base_tons,
          power,
          dice,
          cost_mcr,
          max_tons,
        } = spinal_spec(kind)?;
        let row = serde_json::json!({
          "tl": tl,
          "baseTons": base_tons,
          "power": power,
          "dice": dice,
          "costMcr": cost_mcr,
          "maxTons": max_tons,
        });
        Some((format!("{kind:?}"), row.to_string()))
      })
      .collect();
    let warheads: Vec<_> = [WeaponType::Missile, WeaponType::Torpedo]
      .into_iter()
      .map(|kind| {
        let rows: Vec<_> = Warhead::for_kind(kind)
          .iter()
          .map(|warhead| {
            let rules = warhead.rules(kind);
            let row = serde_json::json!({
              "tl": rules.tl,
              "thrust": rules.thrust,
              "damageDice": rules.damage_dice,
              "factor": rules.factor,
              "ap": rules.ap,
              "smart": rules.smart,
            });
            (format!("{warhead:?}"), row.to_string())
          })
          .collect();
        (format!("{kind:?}"), object(4, &rows))
      })
      .collect();
    let improvement_tons: Vec<u32> = (0..=3).map(|levels| spinal_improvement(levels).0).collect();

    let file = object(
      0,
      &[
        ("rangeBands".to_string(), object(2, &bands)),
        ("mountPower".to_string(), object(2, &mounts)),
        ("weapons".to_string(), object(2, &weapons)),
        ("spinals".to_string(), object(2, &spinals)),
        ("warheads".to_string(), object(2, &warheads)),
        (
          "spinalImprovementTons".to_string(),
          serde_json::json!(improvement_tons).to_string(),
        ),
      ],
    );
    format!("{file}\n")
  }

  /// The weapon rules the frontend shows and checks against: profiles, Power,
  /// range bands and spinal mounts. They are generated from the tables above
  /// rather than copied into TypeScript by hand, because a silent divergence
  /// would let the target board offer a shot that the server then refuses.
  ///
  /// Run with `UPDATE_WEAPON_RULES=1` to rewrite the checked-in file after
  /// changing a table.
  #[test]
  fn frontend_weapon_rules_are_current() {
    const PATH: &str = "../fe/callisto/src/lib/weaponRules.json";

    let generated = frontend_weapon_rules();
    serde_json::from_str::<serde_json::Value>(&generated).expect("the generated rules should be valid JSON");

    if std::env::var("UPDATE_WEAPON_RULES").is_ok() {
      std::fs::write(PATH, &generated).expect("could not write the frontend weapon rules");
      return;
    }

    let on_disk = std::fs::read_to_string(PATH).unwrap_or_default();
    assert_eq!(
      on_disk, generated,
      "{PATH} is stale.  Regenerate it with:\n    UPDATE_WEAPON_RULES=1 cargo test frontend_weapon_rules_are_current"
    );
  }

  /// Every shipped design must survive a load/save round trip byte-for-byte.
  ///
  /// `Weapon` became a mount holding a list of guns so that a turret can hold
  /// different ones, but it still *writes* the older `{kind, mount, modifiers}`
  /// shape whenever every gun matches.  Every design in the library is uniform,
  /// so all 79 files must be untouched by that change -- if this fails, the
  /// compatibility layer has regressed and the library is about to be rewritten.
  #[test]
  fn shipped_designs_round_trip_unchanged() {
    let mut checked = 0;
    for entry in std::fs::read_dir("ship_templates").expect("ship_templates should be readable") {
      let path = entry.expect("readable directory entry").path();
      if path.extension().is_none_or(|ext| ext != "json") {
        continue;
      }
      let body = std::fs::read_to_string(&path).expect("design should be readable");
      let parsed: serde_json::Value =
        serde_json::from_str(&body).unwrap_or_else(|e| panic!("{} is not valid JSON: {e}", path.display()));

      // Round trip only the weapons, which is what this change touches.
      let Some(weapons) = parsed.get("weapons") else {
        continue;
      };
      let loaded: Vec<crate::ship::Weapon> =
        serde_json::from_value(weapons.clone()).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
      let written = serde_json::to_value(&loaded).expect("weapons should serialize");
      assert_eq!(
        &written,
        weapons,
        "{} does not round trip; the weapon compatibility layer has regressed",
        path.display()
      );
      checked += 1;
    }
    assert!(checked > 0, "no designs were checked, so this test proves nothing");
  }

  /// Every weapon in the shipped design library must be one the rules allow.
  ///
  /// Designs are hand-edited JSON, so this is the guard against a typo or a
  /// half-finished migration leaving a ship carrying something that cannot be
  /// fired -- `attack()` refuses an illegal pairing at runtime, which would
  /// silently disarm the ship mid-game rather than failing loudly here.
  #[test]
  fn shipped_designs_use_legal_mounts() {
    use crate::ship::Weapon;

    #[derive(serde::Deserialize)]
    struct JustWeapons {
      #[serde(default)]
      weapons: Vec<Weapon>,
    }

    let mut checked = 0;
    let mut problems = Vec::new();
    for entry in std::fs::read_dir("ship_templates").expect("ship_templates should be readable") {
      let path = entry.expect("readable directory entry").path();
      if path.extension().is_none_or(|ext| ext != "json") {
        continue;
      }
      let body = std::fs::read_to_string(&path).expect("design should be readable");
      let design: JustWeapons =
        serde_json::from_str(&body).unwrap_or_else(|e| panic!("{} is not valid JSON: {e}", path.display()));
      for weapon in &design.weapons {
        checked += 1;
        // Every gun in the mount has to be one the rules allow there.
        for gun in &weapon.guns {
          if profile_for(gun.kind, &weapon.mount).is_none() {
            problems.push(format!("{}: {}", path.display(), String::from(weapon)));
          }
        }
      }
    }

    assert!(
      problems.is_empty(),
      "designs carry weapons the rules do not allow:\n  {}",
      problems.join("\n  ")
    );
    assert!(checked > 0, "no weapons were checked, so this test proves nothing");
  }

  /// The TL bonus is awarded to the better-teched observer only, and never
  /// turns into a penalty when facing a higher-TL ship without stealth.
  #[test]
  fn tl_bonus_favours_the_observer_and_never_penalises() {
    // High Guard's worked example: a TL15 ship detecting a TL12 ship.
    assert_eq!(detection_modifiers(15, 12, None), 3);
    // Equal tech, nothing to award.
    assert_eq!(detection_modifiers(12, 12, None), 0);
    // Observer is three TLs behind, but a plain hull carries no TL penalty.
    assert_eq!(detection_modifiers(12, 15, None), 0);
  }

  /// Stealth grades come straight off the Stealth Types table (High Guard
  /// p. 14): Basic and Improved both -2, Enhanced -4, Advanced -6.
  #[test]
  fn stealth_grades_match_the_table() {
    for (grade, expected) in [
      (Stealth::Basic, -2),
      (Stealth::Improved, -2),
      (Stealth::Enhanced, -4),
      (Stealth::Advanced, -6),
    ] {
      assert_eq!(
        detection_modifiers(12, 12, Some(grade)),
        expected,
        "grade {grade:?} should apply DM{expected}"
      );
    }
  }

  /// "An additional DM-1 for every Tech Level the ship is higher than the
  /// sensors trying to locate it" - stealth only, and only in that direction.
  #[test]
  fn stealth_adds_a_tl_penalty_only_when_the_target_is_ahead() {
    // Target three TLs ahead: -6 grade, -3 TL.
    assert_eq!(detection_modifiers(12, 15, Some(Stealth::Advanced)), -9);
    // Level pegging: grade only.
    assert_eq!(detection_modifiers(15, 15, Some(Stealth::Advanced)), -6);
  }

  /// The old implementation clamped the whole term with `.min(0)`, so a big
  /// tech advantage could never overcome a stealth coating. It should.
  #[test]
  fn a_large_tl_advantage_can_beat_stealth() {
    // TL15 observer against a TL8 Basic-stealth hull: +7 TL, -2 grade.
    assert_eq!(detection_modifiers(15, 8, Some(Stealth::Basic)), 5);
    // The two TL terms never both fire, so this stays a plain sum.
    assert_eq!(detection_modifiers(14, 12, Some(Stealth::Enhanced)), -2);
  }

  /// A silent, drifting, undamaged ship with its plant down: the baseline every
  /// row below is measured against.
  fn silent() -> Emissions {
    Emissions {
      active_sensors: false,
      thrust_g: 0,
      power_plant: false,
      fired_weapons: false,
      crit_severity: 0,
      transmitting: false,
    }
  }

  /// The unified emissions table. Each row on its own, then stacking.
  #[test]
  fn emissions_rows_match_the_tables() {
    assert_eq!(silent().detection_dm(), 0, "nothing to notice");

    for (label, e, expected) in [
      (
        "active sensors",
        Emissions {
          active_sensors: true,
          ..silent()
        },
        2,
      ),
      // The book's example: "A target ship applying Thrust 3 provides DM+3".
      (
        "+1 per Thrust",
        Emissions {
          thrust_g: 3,
          ..silent()
        },
        3,
      ),
      (
        "power plant",
        Emissions {
          power_plant: true,
          ..silent()
        },
        1,
      ),
      (
        "firing gives you away",
        Emissions {
          fired_weapons: true,
          ..silent()
        },
        2,
      ),
      (
        "+1 per Severity",
        Emissions {
          crit_severity: 3,
          ..silent()
        },
        3,
      ),
      (
        "transponder or comms",
        Emissions {
          transmitting: true,
          ..silent()
        },
        6,
      ),
    ] {
      assert_eq!(e.detection_dm(), expected, "{label}");
    }
  }

  /// Rows stack: a ship doing two loud things is easier to find than one doing
  /// a single loud thing. This is the case the two-table split obscured, since
  /// firing only ever appeared on the reacquisition table.
  #[test]
  fn emission_rows_stack() {
    let lit_and_firing = Emissions {
      active_sensors: true,
      fired_weapons: true,
      ..silent()
    };
    assert_eq!(lit_and_firing.detection_dm(), 4, "+2 and +2, not +2");

    // Running dark while shooting still gives something away, which is what
    // stops a stealth ship firing from total concealment indefinitely.
    let dark_firing_running = Emissions {
      thrust_g: 3,
      power_plant: true,
      fired_weapons: true,
      ..silent()
    };
    assert_eq!(dark_firing_running.detection_dm(), 6);

    // Everything at once, with and without the comms row.
    let loud = Emissions {
      active_sensors: true,
      thrust_g: 6,
      power_plant: true,
      fired_weapons: true,
      crit_severity: 2,
      transmitting: true,
    };
    assert_eq!(loud.detection_dm(), 19);
    assert_eq!(
      Emissions {
        transmitting: false,
        ..loud
      }
      .detection_dm(),
      13
    );
  }
}

/// The Spinal Mount Weapons and Spinal Mounts Improvement tables (High Guard
/// p. 35), and the published designs built from them.
#[cfg(test)]
mod spinal_tests {
  use super::*;
  use crate::ship::{weapon_mount_power, Weapon};
  use strum::IntoEnumIterator;

  fn spinal(kind: WeaponType, multiple: u8, tl: Option<u8>) -> Weapon {
    Weapon::single(kind, WeaponMount::Spinal { multiple, tl })
  }

  /// Each type at 1× and 3×: its range, traits, dice and Power per multiple.
  #[test]
  fn profiles_follow_the_table() {
    // (kind, TL, range, AP, dice a multiple, Power a multiple, armour %)
    let table = [
      (WeaponType::MassDriver, 10, Range::Short, 15, 4, 250, 0),
      (WeaponType::Meson, 12, Range::Long, AP_INFINITE, 6, 1_000, 0),
      (WeaponType::Particle, 11, Range::VeryLong, 0, 8, 1_000, 3),
      (WeaponType::Railgun, 10, Range::Medium, 20, 4, 500, 2),
    ];
    for (kind, tl, range, ap, dice, power, percent) in table {
      for multiple in [1_u8, 3] {
        let weapon = spinal(kind, multiple, None);
        let profile = profile_for(kind, &weapon.mount).unwrap();
        assert_eq!(profile.tl, tl, "{kind:?}");
        assert_eq!(profile.max_range, Some(range), "{kind:?}");
        assert_eq!(profile.ap, ap, "{kind:?}");
        assert_eq!(profile.damage_dice, dice * multiple, "{kind:?} at {multiple}×");
        assert_eq!(profile.armour_percent, percent, "{kind:?}");
        assert!(profile.use_multiple && profile.salvo.is_none(), "{kind:?}");
        assert_eq!(
          weapon_mount_power(&weapon),
          power * u32::from(multiple),
          "{kind:?} at {multiple}×"
        );
      }
    }
    assert!(
      profile_for(WeaponType::Meson, &spinal(WeaponType::Meson, 1, None).mount)
        .unwrap()
        .radiation
    );
    assert!(
      profile_for(WeaponType::Particle, &spinal(WeaponType::Particle, 1, None).mount)
        .unwrap()
        .radiation
    );
    assert!(
      profile_for(WeaponType::MassDriver, &spinal(WeaponType::MassDriver, 1, None).mount)
        .unwrap()
        .bombardment
    );
    assert_eq!(damage_multiple(MountClass::Spinal), 1_000);
    // The book's own example: "a 15,000-ton meson spinal mount consumes 2,000
    // Power, deals 12D damage".
    let example = spinal(WeaponType::Meson, 2, Some(12));
    assert_eq!(spinal_tons(WeaponType::Meson, 2, 12), Some(15_000));
    assert_eq!(profile_for(WeaponType::Meson, &example.mount).unwrap().damage_dice, 12);
    assert_eq!(weapon_mount_power(&example), 2_000);
  }

  /// Only the four types come in a spinal mount.
  #[test]
  fn nothing_else_is_a_spinal() {
    for kind in WeaponType::iter() {
      let legal = matches!(
        kind,
        WeaponType::MassDriver | WeaponType::Meson | WeaponType::Particle | WeaponType::Railgun
      );
      assert_eq!(weapon_profile(kind, MountClass::Spinal).is_some(), legal, "{kind:?}");
    }
  }

  /// "+1: -10%, +2: -15%, +3: -20%" of the tons, and the published designs
  /// come out at their stated tonnage.
  #[test]
  fn published_spinals_have_their_tonnage() {
    assert_eq!(spinal_improvement(0), (100, 100));
    assert_eq!(spinal_improvement(1), (90, 110));
    assert_eq!(spinal_improvement(2), (85, 120));
    assert_eq!(spinal_improvement(3), (80, 130));
    assert_eq!(spinal_improvement(5), (80, 130), "three levels is the most");
    for (design, kind, multiple, tl, tons) in [
      // Wind-class, as the HG FAQ corrects it: meson TL15 3× (HG p. 266).
      ("Wind", WeaponType::Meson, 3, 15, 18_000),
      // Ghalalk: particle TL14 1× (HG p. 243).
      ("Ghalalk", WeaponType::Particle, 1, 14, 2_800),
      // Azhanti High Lightning, as the HG FAQ corrects it: particle TL12 2×
      // on a TL14 hull (HG p. 258).
      ("Azhanti High Lightning", WeaponType::Particle, 2, 12, 6_300),
      // Atlantic: meson TL14 1× (HG p. 262).
      ("Atlantic", WeaponType::Meson, 1, 14, 6_375),
      // Tigress: meson TL15 11× (HG p. 284, HG FAQ).
      ("Tigress", WeaponType::Meson, 11, 15, 66_000),
    ] {
      assert_eq!(spinal_tons(kind, multiple, tl), Some(tons), "{design}");
    }
    assert_eq!(spinal_tons(WeaponType::Meson, 1, 11), None, "a meson spinal needs TL12");
    assert_eq!(spinal_tons(WeaponType::Beam, 1, 15), None);
  }

  /// One Hardpoint per 100 tons, rounding up (High Guard p. 34).
  #[test]
  fn hardpoints_round_up() {
    assert_eq!(spinal_hardpoints(18_000), 180);
    assert_eq!(spinal_hardpoints(6_375), 64);
    assert_eq!(spinal_hardpoints(2_800), 28);
  }

  /// A design is refused a spinal over its type's largest, over half its
  /// hull, below the weapon's TL, of a weapon with no spinal, or as several.
  #[test]
  fn spinal_designs_are_checked() {
    let check = |weapon: &Weapon, tons, tl| spinal_problem(weapon, tons, tl);
    // The Wind: 18,000 tons on a 75,000-ton hull.
    assert_eq!(check(&spinal(WeaponType::Meson, 3, None), 75_000, 15), None);
    // Exactly half the hull is allowed; a ton more is not.
    assert_eq!(check(&spinal(WeaponType::Meson, 3, None), 36_000, 15), None);
    let over_half = check(&spinal(WeaponType::Meson, 3, None), 35_999, 15).unwrap();
    assert!(over_half.contains("half"), "{over_half}");
    // A TL15 meson tops out at 12× (72,000 of a 75,000 limit); 13× is over.
    assert_eq!(check(&spinal(WeaponType::Meson, 12, None), 1_000_000, 15), None);
    let too_big = check(&spinal(WeaponType::Meson, 13, None), 1_000_000, 15).unwrap();
    assert!(too_big.contains("largest"), "{too_big}");
    // The weapon's own TL rules where it is stated.
    let low = check(&spinal(WeaponType::Meson, 1, Some(11)), 100_000, 15).unwrap();
    assert!(low.contains("TL12"), "{low}");
    assert!(
      check(&spinal(WeaponType::Meson, 1, None), 100_000, 11).is_some(),
      "design TL too low"
    );
    assert!(check(&spinal(WeaponType::Beam, 1, None), 100_000, 15).is_some());
    assert!(check(&spinal(WeaponType::Meson, 0, None), 100_000, 15).is_some());
    assert!(check(&spinal(WeaponType::Meson, 1, None).times(2), 100_000, 15).is_some());
    // Any other mount is none of this check's business.
    assert_eq!(check(&Weapon::single(WeaponType::Meson, WeaponMount::Barbette), 10, 7), None);
  }

  #[test]
  fn short_band_splits_at_one_and_ten_kilometres() {
    assert_eq!(ShortBand::of(0), ShortBand::Adjacent);
    assert_eq!(ShortBand::of(999), ShortBand::Adjacent);
    assert_eq!(ShortBand::of(1_000), ShortBand::Close);
    assert_eq!(ShortBand::of(10_000), ShortBand::Close);
    assert_eq!(ShortBand::of(10_001), ShortBand::Short);
    assert_eq!(ShortBand::of(1_250_000), ShortBand::Short);
  }
}

/// High Guard p. 27's size rules, p. 31's radiation and the large-ship
/// tables, and p. 10's hull points over every shipped design.
#[cfg(test)]
mod large_ship_tests {
  use super::*;

  /// Every mount class at every size, with the thresholds' edges: exactly
  /// 2,000 tons is not "larger than 2,000", and a spinal crits anything.
  #[test]
  fn criticals_ignored_by_size_and_mount() {
    use MountClass::{Barbette, Battery, Fixed, LargeBay, MediumBay, SmallBay, Spinal, Turret};
    let crits = |tons: u32| -> Vec<MountClass> {
      [Turret, Barbette, Fixed, Battery, SmallBay, MediumBay, LargeBay, Spinal]
        .into_iter()
        .filter(|mount| !ignores_primary_critical(tons, *mount))
        .collect()
    };
    let everything = vec![Turret, Barbette, Fixed, Battery, SmallBay, MediumBay, LargeBay, Spinal];
    assert_eq!(crits(400), everything);
    assert_eq!(crits(2_000), everything, "exactly 2,000 tons still takes a turret's critical");
    assert_eq!(crits(2_001), vec![Fixed, Battery, SmallBay, MediumBay, LargeBay, Spinal]);
    assert_eq!(crits(10_000), vec![Fixed, Battery, SmallBay, MediumBay, LargeBay, Spinal]);
    assert_eq!(crits(10_001), vec![MediumBay, LargeBay, Spinal]);
    assert_eq!(crits(100_000), vec![MediumBay, LargeBay, Spinal]);
    assert_eq!(crits(100_001), vec![LargeBay, Spinal]);
    assert_eq!(crits(1_000_000), vec![LargeBay, Spinal]);
    for tons in [10, 2_000, 2_001, 5_000, 10_001, 100_001, 1_000_000] {
      assert!(!ignores_primary_critical(tons, Spinal), "a spinal always crits, at {tons} tons");
    }
  }

  #[test]
  fn the_large_ship_tables_start_above_five_thousand_tons() {
    assert!(!is_capital(5_000));
    assert!(is_capital(5_001));
  }

  /// HG p. 10: 1 per 2.5 tons, per 2 from 25,000, per 1.5 from 100,000.
  #[test]
  fn hull_points_follow_the_size_bands() {
    assert_eq!(base_hull_points(400), 160);
    assert_eq!(base_hull_points(6), 2);
    assert_eq!(base_hull_points(24_999), 9_999);
    assert_eq!(base_hull_points(25_000), 12_500);
    assert_eq!(base_hull_points(75_000), 37_500);
    assert_eq!(base_hull_points(100_000), 66_666);
    assert_eq!(base_hull_points(500_000), 333_333);
    assert_eq!(base_hull_points(1_000_000), 666_666);
    // Reinforced, dispersed, and the Wind-class's 41,250 for 75,000 tons
    // reinforced.
    assert!(hull_points_options(1_000).contains(&440));
    assert!(hull_points_options(600).contains(&216));
    assert!(hull_points_options(75_000).contains(&41_250));
    // A planetoid's +25%: the Jaellemo's 31,250 for 50,000 tons.
    assert!(hull_points_options(50_000).contains(&31_250));
    assert!(hull_points_note(400, 160).is_none());
    assert!(hull_points_note(360, 160).is_some());
    // The book rounds down, the design sheet up: both pass.
    assert!(hull_points_note(70, 30).is_none(), "the Torpedo Boat, 30.8 printed 30");
    assert!(hull_points_note(20, 9).is_none(), "a reinforced 20-ton fighter, 8.8 to 9");
    assert!(
      hull_points_note(16, 8).is_none(),
      "16 tons: 6.4 up to 7, reinforced 7.7 up to 8"
    );
    assert!(hull_points_note(20, 15).is_some(), "but not anything at all: 14 is the most");
  }

  /// Every shipped design's hull is one the formula gives, apart from the
  /// listed exceptions, each with its reason.
  #[test]
  fn shipped_designs_have_the_books_hull_points() {
    #[derive(serde::Deserialize)]
    struct HullOnly {
      name: String,
      displacement: u32,
      hull: u32,
    }
    // The published figure, kept as the design's.
    let exceptions: [(&str, &str); 1] = [(
      "Laboratory Ship - Type L",
      "High Guard p. 185 prints Hull 160 for a 360-ton dispersed hull, which the formula makes 129; 160 is the figure for 400 tons",
    )];
    let mut checked = 0;
    let mut problems = Vec::new();
    for entry in std::fs::read_dir("ship_templates").expect("ship_templates should be readable") {
      let path = entry.expect("readable directory entry").path();
      if path.extension().is_none_or(|ext| ext != "json") {
        continue;
      }
      let body = std::fs::read_to_string(&path).expect("design should be readable");
      let design: HullOnly =
        serde_json::from_str(&body).unwrap_or_else(|e| panic!("{} is not valid JSON: {e}", path.display()));
      checked += 1;
      let excepted = exceptions.iter().any(|(name, _)| *name == design.name);
      match hull_points_note(design.displacement, design.hull) {
        Some(note) if !excepted => problems.push(format!("{}: {note}", design.name)),
        None if excepted => problems.push(format!("{} is listed as an exception but needs none", design.name)),
        _ => {}
      }
    }
    assert!(checked > 40, "only {checked} designs read");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
  }

  #[test]
  fn one_sensor_station_per_full_7500_tons() {
    assert_eq!(jam_operators(100), 1);
    assert_eq!(jam_operators(7_499), 1);
    assert_eq!(jam_operators(7_500), 1);
    assert_eq!(jam_operators(14_999), 1);
    assert_eq!(jam_operators(15_000), 2);
    assert_eq!(jam_operators(75_000), 10, "HG p. 34's example");
    assert_eq!(jam_operators(500_000), 66);
  }

  /// Crew Critical Hit Severity (HG p. 27) and the DMs it leaves.
  #[test]
  fn crew_losses_and_their_dms() {
    assert_eq!((1..=6).map(crew_crit_percent).collect::<Vec<_>>(), vec![1, 5, 10, 15, 20, 25]);
    assert_eq!(crew_loss_dm(100, 100), 0);
    assert_eq!(crew_loss_dm(91, 100), 0);
    assert_eq!(
      crew_loss_dm(90, 100),
      -1,
      "a severity-3 hit's 10% is not \"restored above 90%\""
    );
    assert_eq!(crew_loss_dm(71, 100), -1);
    assert_eq!(crew_loss_dm(70, 100), -2);
    assert_eq!(crew_loss_dm(26, 100), -2);
    assert_eq!(crew_loss_dm(25, 100), -4);
    assert_eq!(crew_loss_dm(0, 100), -4);
    assert_eq!(crew_loss_dm(1_801, 2_000), 0, "exact hundredths, not rounded ones");
    assert_eq!(crew_loss_dm(0, 0), 0, "a design with no crew has nobody to lose");
  }

  /// HG p. 31: DM-1 per 10% of hull lost to radiation weapons, per 40%
  /// with shielding, which mesons ignore.
  #[test]
  fn radiation_wears_the_crew_down() {
    assert_eq!(radiation_dm(1_000, 99, 0, false), 0);
    assert_eq!(radiation_dm(1_000, 100, 0, false), -1);
    assert_eq!(radiation_dm(1_000, 350, 0, false), -3);
    assert_eq!(radiation_dm(1_000, 200, 150, false), -3);
    assert_eq!(radiation_dm(1_000, 399, 0, true), 0);
    assert_eq!(radiation_dm(1_000, 400, 0, true), -1);
    assert_eq!(
      radiation_dm(1_000, 400, 100, true),
      -2,
      "the meson's share ignores the shielding"
    );
    assert_eq!(radiation_dm(0, 400, 100, true), 0);
  }

  /// Cargo and Weapons Critical Hit Severity (HG p. 27).
  #[test]
  fn the_cargo_and_weapons_table() {
    let mut dice = [3u8, 4, 5, 6, 1, 2].into_iter().cycle();
    let mut d6 = || dice.next().unwrap();
    assert_eq!(system_loss(1, &mut d6), SystemLoss::Disabled(7), "2D%");
    assert_eq!(system_loss(2, &mut d6), SystemLoss::Disabled(30), "D3 x 10%, a 5 being a 3");
    assert_eq!(system_loss(3, &mut d6), SystemLoss::Destroyed(60), "1D x 10%");
    assert_eq!(system_loss(4, &mut d6), SystemLoss::AllDestroyed { hull: false });
    assert_eq!(system_loss(5, &mut d6), SystemLoss::AllDestroyed { hull: true });
    assert_eq!(system_loss(6, &mut d6), SystemLoss::AllDestroyed { hull: true });

    // A share of a battery, rounded up and never nothing.
    assert_eq!(SystemLoss::Disabled(30).of(12), 4);
    assert_eq!(SystemLoss::Disabled(7).of(12), 1);
    assert_eq!(SystemLoss::Disabled(7).of(1), 1, "a spinal is one mount, so it goes out");
    assert_eq!(SystemLoss::Destroyed(60).of(32), 20);
    assert_eq!(SystemLoss::AllDestroyed { hull: true }.of(9), 9);
    assert_eq!(SystemLoss::Disabled(50).of(0), 0);

    assert_eq!(CargoHit::of(1), CargoHit::Fighters);
    assert_eq!(CargoHit::of(2), CargoHit::Fighters);
    assert_eq!(CargoHit::of(3), CargoHit::SmallCraft);
    assert_eq!(CargoHit::of(4), CargoHit::FrozenWatch);
    assert_eq!(CargoHit::of(5), CargoHit::Cargo);
    assert_eq!(CargoHit::of(6), CargoHit::Cargo);
  }
}
