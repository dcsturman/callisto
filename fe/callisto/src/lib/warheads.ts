/**
 * The types of missile and torpedo (High Guard pp. 36-41): what each is called
 * and its rules, which are the server's own (`warhead.rs`).
 *
 * Most ships carry only standard ones, so the type is named only where there
 * is another to tell them from.
 */
import type {Warhead} from "../generated/Warhead";
import RULES from "./weaponRules.json";

export type {Warhead};

/** The weapons that launch something: a missile rack or a torpedo tube. */
export type LauncherKind = "Missile" | "Torpedo";

/** One type of missile or torpedo, mirroring the Rust `WarheadRules`. */
export interface WarheadRule {
  tl: number;
  /** Thrust, in G. */
  thrust: number;
  damageDice: number;
  /** What the damage roll is multiplied by. */
  factor: number;
  ap: number;
  /** Whether it has the Smart trait's DM to hit. */
  smart: boolean;
}

/** The types each weapon can launch, in the order a launcher uses them. */
export const WARHEAD_RULES = RULES.warheads as Record<LauncherKind, Partial<Record<Warhead, WarheadRule>>>;

const LABELS: Record<Warhead, string> = {
  Standard: "standard",
  Advanced: "advanced",
  LongRange: "long-range",
  Ion: "ion",
  Nuclear: "nuclear",
  BombPumped: "bomb-pumped",
  Plasma: "plasma",
};

/** The types a weapon can launch, standard first. */
export const warheadsOf = (kind: LauncherKind): Warhead[] => Object.keys(WARHEAD_RULES[kind]) as Warhead[];

/** "ion", "long-range". */
export const warheadLabel = (warhead: Warhead): string => LABELS[warhead];

/** The rules of a type, or of the standard one if the weapon can't launch that type. */
export const warheadRule = (kind: string, warhead: Warhead | undefined): WarheadRule | undefined => {
  const rules = WARHEAD_RULES[kind === "Torpedo" ? "Torpedo" : "Missile"];
  return rules[warhead ?? "Standard"] ?? rules.Standard;
};

/** "1 missile", "3 torpedoes", "3 ion missiles": the type is left out when it is standard. */
export const munitionCount = (count: number, kind: string, warhead: Warhead | undefined): string => {
  const [one, many] = kind === "Torpedo" ? ["torpedo", "torpedoes"] : ["missile", "missiles"];
  const type = warhead == null || warhead === "Standard" ? "" : `${warheadLabel(warhead)} `;
  return `${count.toLocaleString()} ${type}${count === 1 ? one : many}`;
};

/**
 * The Smart trait's DM: the Tech Level of the missile or its launcher,
 * whichever is higher, less the target's, from 1 to 6 (Core Rulebook p. 173).
 * 0 for a type without the trait.
 */
export const smartDm = (kind: string, warhead: Warhead | undefined, launcherTl: number, targetTl: number): number => {
  const rule = warheadRule(kind, warhead);
  return rule?.smart ? Math.min(6, Math.max(1, Math.max(rule.tl, launcherTl) - targetTl)) : 0;
};

/** What a type does, in a line: "TL 8, thrust 15, 3D damage." */
export const describeWarhead = (kind: LauncherKind, warhead: Warhead): string => {
  const rule = warheadRule(kind, warhead);
  if (rule == null) {
    return "";
  }
  const roll = `${rule.damageDice}D${rule.factor > 1 ? `×${rule.factor}` : ""}`;
  const damage =
    warhead === "Ion"
      ? `${roll} off the target's Power for a round, and no damage to her hull`
      : `${roll} damage${rule.ap > 0 ? `, AP ${rule.ap}` : ""}`;
  const extras: Partial<Record<Warhead, string>> = {
    Nuclear: "; radiation; nuclear dampers stop it",
    BombPumped: "; DM-2 to shoot it down, and sand works against it",
  };
  return `TL ${rule.tl}, thrust ${rule.thrust}, ${damage}${extras[warhead] ?? ""}.`;
};
