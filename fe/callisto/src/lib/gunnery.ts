/**
 * What a gunner needs to know before pressing a button: how far a target is,
 * whether a given mount reaches it, and what the shot would roll at.
 *
 * Reads the server's own tables, through `weaponRules.ts`: the server decides
 * whether the shot lands, and a board that disagreed would be worse than none.
 */
import {Weapon, weaponGuns} from "lib/weapon";
import {BANDS, Band, WeaponRule, weaponRule} from "lib/weaponRules";

/** The rules for each gun in this mount, leaving out any that is not sold in it. */
const gunRules = (weapon: Weapon): WeaponRule[] =>
  weaponGuns(weapon)
    .map((gun) => weaponRule(gun.kind, weapon.mount))
    .filter((rule): rule is WeaponRule => rule != null);

/** Whether this mount can shoot something at `band`. */
export const reaches = (weapon: Weapon, band: Band): boolean =>
  // A launcher has no reach of its own: the salvo flies to the target.
  gunRules(weapon).some(
    ({maxRange}) => maxRange == null || BANDS.indexOf(band) <= BANDS.indexOf(maxRange),
  );

/** The furthest band this mount reaches, for a summary line; null for no limit or no guns. */
export const maxBand = (weapon: Weapon): Band | null => {
  let furthest: Band | null = null;
  for (const {maxRange} of gunRules(weapon)) {
    if (maxRange == null) {
      // Unlimited beats anything else in the mount.
      return null;
    }
    if (furthest == null || BANDS.indexOf(maxRange) > BANDS.indexOf(furthest)) {
      furthest = maxRange;
    }
  }
  return furthest;
};
