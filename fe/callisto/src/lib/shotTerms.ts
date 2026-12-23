/**
 * The DMs on an attack that come from the ships and the weapon rather than
 * from who is firing, term by term as the server's `attack_terms` counts them
 * (`combat.rs`). The odds card and the target board both read these, so the
 * two agree about the same shot.
 */
import {Ship} from "lib/entities";
import {AttackingGun} from "lib/gunnery";
import {RANGE_BAND_RULES} from "lib/weaponRules";
import {bandName} from "lib/range";
import type {ShipDesignTemplate} from "lib/shipDesignTemplates";
import {shortBandOf, spinalRangeDm, spinalSizeDm} from "lib/spinal";
import {WeaponMount, spinalOf} from "lib/weapon";

/** One DM on an attack roll, and what it is for. */
export type Term = [string, number];

/** A ship and its design; the design is undefined until its template has loaded. */
export interface Combatant {
  ship: Ship;
  design: ShipDesignTemplate | undefined;
}

/**
 * House rule: the DM on every attack against a craft under 100 tons, salvoes
 * included. It adds to the DMs in {@link targetSizeDm}.
 */
export const smallCraftDm = (tons: number): number =>
  tons <= 10 ? -4 : tons < 25 ? -3 : tons < 50 ? -2 : tons < 100 ? -1 : 0;

/**
 * The DM for a weapon laid for capital ships against a target of `tons`: a
 * spinal's (High Guard p. 34), a torpedo's (p. 39) or a bay gun's (p. 31).
 * Null when it cannot attack the target at all, which is a spinal against a
 * ship under 2,000 tons that has not `heldStill`.
 */
export const targetSizeDm = (
  gun: AttackingGun,
  mount: WeaponMount,
  tons: number,
  heldStill: boolean,
): number | null => {
  if (spinalOf(mount) != null) {
    return spinalSizeDm(tons) ?? (heldStill ? -8 : null);
  }
  if (gun.kind === "Torpedo") {
    return tons < 2_000 ? -2 : 0;
  }
  if (typeof mount === "object" && "Bay" in mount && !gun.salvo) {
    return tons <= 100 ? -4 : tons <= 2_000 ? -2 : 0;
  }
  return 0;
};

/**
 * What the weapon, the range, the target's size and the sensor lock do to an
 * attack at `metres`, zero terms included. Null when the target is too small
 * for the weapon to attack.
 *
 * Leaves out whoever is firing, either ship's software and the target's
 * dodge, which the caller knows only for its own side. A target whose design
 * has not loaded gets no size DM.
 */
export const shotTerms = (
  gun: AttackingGun,
  mount: WeaponMount,
  attacker: Combatant,
  target: Combatant,
  metres: number,
): Term[] | null => {
  const band = bandName(metres);
  const tons = target.design?.displacement;
  const sizeDm = tons == null ? 0 : targetSizeDm(gun, mount, tons, target.ship.held_still ?? false);
  if (sizeDm == null) {
    return null;
  }
  const spinalClose = spinalOf(mount) != null && band === "Short";
  // "For now assume all missiles are smart missiles": the guidance bonus is
  // the attacker's TL over the target's, never less than 1 nor more than 6.
  const guidance = Math.min(6, Math.max(1, (attacker.design?.tl ?? 0) - (target.design?.tl ?? 0)));
  return [
    ["smart missile (attacker's TL over target's)", gun.salvo ? guidance : 0],
    ["weapon", gun.rule.hitMod],
    // The salvo flies to the target, so the range it was launched at does not count.
    [`range (${band})`, gun.salvo ? 0 : RANGE_BAND_RULES[band].attackDm],
    ["target size", sizeDm],
    ["small craft", tons == null ? 0 : smallCraftDm(tons)],
    [
      `spinal at ${shortBandOf(metres)}`,
      spinalClose ? spinalRangeDm(attacker.design?.displacement ?? 0, shortBandOf(metres)) : 0,
    ],
    ["orbital bombardment", gun.rule.bombardment && (target.ship.current_maneuver ?? 0) > 0 ? -12 : 0],
    ["sensor lock", attacker.ship.sensor_locks?.includes(target.ship.name) ? 2 : 0],
  ];
};

/** What the terms come to. */
export const totalDm = (terms: Term[]): number => terms.reduce((total, [, value]) => total + value, 0);

/** The terms that count for something, "weapon +4, range (Long) -2", or `none` when nothing does. */
export const describeTerms = (terms: Term[], none: string): string =>
  terms
    .filter(([, value]) => value !== 0)
    .map(([name, value]) => `${name} ${value >= 0 ? "+" : ""}${value}`)
    .join(", ") || none;
