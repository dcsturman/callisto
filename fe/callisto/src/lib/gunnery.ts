/**
 * What a gunner needs to know before pressing a button: how far a target is,
 * whether a given mount reaches it, and what the shot would roll at.
 *
 * Reads the server's own tables, through `weaponRules.ts`: the server decides
 * whether the shot lands, and a board that disagreed would be worse than none.
 */
import {Gun, Weapon, WeaponMount, attackKinds, weaponGuns} from "lib/weapon";
import type {Warhead} from "lib/warheads";
import {BANDS, Band, WeaponRule, weaponRule} from "lib/weaponRules";

/** Long Range adds a band, "to a maximum of Very Long" (High Guard p. 71). */
const oneBandFurther = (band: Band): Band =>
  BANDS[Math.min(BANDS.indexOf(band) + 1, BANDS.indexOf("Very Long"))];

/**
 * A gun's rules as this one is built and carried, or null where the rules do
 * not sell it in this mount. Mirrors the parts of the server's
 * `WeaponProfile::with_modifiers` and `on_hull` that reach and accuracy need.
 *
 * On a hull under 100 tons every weapon sits on a Firmpoint, where a gun
 * reaches Short whatever its upgrades and a launcher is not limited (High
 * Guard p. 26). `displacement` is undefined while the design is not known,
 * and then no such limit is applied.
 */
export const gunRule = (gun: Gun, mount: WeaponMount, displacement: number | undefined): WeaponRule | null => {
  const rule = weaponRule(gun.kind, mount);
  if (rule == null) {
    return null;
  }
  let {hitMod, maxRange} = rule;
  for (const modifier of gun.modifiers ?? []) {
    if (modifier === "Accurate") {
      hitMod += 1;
    } else if (modifier === "Inaccurate") {
      hitMod -= 1;
    } else if (modifier === "LongRange" && maxRange != null) {
      maxRange = oneBandFurther(maxRange);
    }
  }
  if (displacement != null && displacement < 100 && maxRange != null) {
    maxRange = "Short";
  }
  return {...rule, hitMod, maxRange};
};

/** One of the weapon types a mount can attack with. */
export interface AttackingGun {
  kind: string;
  rule: WeaponRule;
  /** Whether it launches missiles or torpedoes rather than shooting. */
  salvo: boolean;
  /** The type of missile or torpedo, for a launcher. Absent for the standard one. */
  warhead?: Warhead;
}

/**
 * What a mount can attack with: one entry for each weapon type, since a mixed
 * turret fires one type a round. Each has the upgrades of the first gun of its
 * type, as the server's `Weapon::firing` does. Sandcasters and other defences
 * are left out, and so is any gun the rules do not sell in this mount.
 */
export const attackingGuns = (weapon: Weapon, displacement: number | undefined): AttackingGun[] =>
  attackKinds(weapon).flatMap((kind) => {
    const gun = weaponGuns(weapon).find((other) => other.kind === kind);
    const rule = gun == null ? null : gunRule(gun, weapon.mount, displacement);
    return rule == null ? [] : [{kind, rule, salvo: rule.salvo != null}];
  });

/** Whether this gun can attack something at `band`. */
export const gunReaches = ({rule: {maxRange}}: AttackingGun, band: Band): boolean =>
  // A launcher has no reach of its own: the salvo flies to the target.
  maxRange == null || BANDS.indexOf(band) <= BANDS.indexOf(maxRange);
