import type {Magazine} from "../generated/Magazine";
import {LauncherKind, Warhead, warheadLabel, warheadsOf} from "lib/warheads";
import {Weapon, countOfKind, fullSalvo, spinalOf, weaponGuns, weaponMounts} from "lib/weapon";

/**
 * Missiles, torpedoes and sandcaster canisters: in a mount, or in stores.
 * `missiles` and `torpedoes` count the standard ones; the other types have
 * counts of their own, left out at zero. In a capacity they are the places for
 * missiles or torpedoes of any type.
 */
export type {Magazine};

export const EMPTY_MAGAZINE: Magazine = {missiles: 0, torpedoes: 0, sand: 0};

/** The munitions a mount can hold, in the order they are listed. */
export const MUNITIONS: {key: "missiles" | "torpedoes" | "sand"; kind: string; label: string}[] = [
  {key: "missiles", kind: "Missile", label: "missiles"},
  {key: "torpedoes", kind: "Torpedo", label: "torpedoes"},
  {key: "sand", kind: "Sand", label: "canisters"},
];

/** Where each type of missile and torpedo is counted. */
const TYPE_KEYS: Record<LauncherKind, Partial<Record<Warhead, keyof Magazine>>> = {
  Missile: {
    Standard: "missiles",
    Advanced: "advanced_missiles",
    LongRange: "long_range_missiles",
    Ion: "ion_missiles",
    Nuclear: "nuclear_missiles",
  },
  Torpedo: {
    Standard: "torpedoes",
    Advanced: "advanced_torpedoes",
    Ion: "ion_torpedoes",
    Nuclear: "nuclear_torpedoes",
    BombPumped: "bomb_pumped_torpedoes",
    Plasma: "plasma_torpedoes",
  },
};

const isLauncher = (kind: string): kind is LauncherKind => kind === "Missile" || kind === "Torpedo";

/** The field that counts one type, or undefined for a type the weapon can't launch. */
export const typeKey = (kind: string, warhead: Warhead): keyof Magazine | undefined =>
  isLauncher(kind) ? TYPE_KEYS[kind][warhead] : undefined;

/** How many of one type of missile or torpedo there are. */
export const countOfType = (magazine: Magazine, kind: string, warhead: Warhead): number => {
  const key = typeKey(kind, warhead);
  return key == null ? 0 : (magazine[key] ?? 0);
};

/** One type of missile or torpedo, and how many there are. */
export interface TypeCount {
  warhead: Warhead;
  count: number;
}

/** The types of missile or torpedo here, in the order a launcher uses them. */
export const typesHeld = (magazine: Magazine, kind: string): TypeCount[] =>
  isLauncher(kind)
    ? warheadsOf(kind)
        .map((warhead) => ({warhead, count: countOfType(magazine, kind, warhead)}))
        .filter(({count}) => count > 0)
    : [];

/** How many munitions a gun can use, of every type together. */
export const totalOf = (magazine: Magazine, kind: string): number =>
  kind === "Sand" ? magazine.sand : typesHeld(magazine, kind).reduce((sum, {count}) => sum + count, 0);

/** "9 standard, 3 ion", or null when every missile or torpedo is standard. */
export const describeMix = (magazine: Magazine, kind: string): string | null => {
  const types = typesHeld(magazine, kind);
  return types.some(({warhead}) => warhead !== "Standard")
    ? types.map(({warhead, count}) => `${count} ${warheadLabel(warhead)}`).join(", ")
    : null;
};

/** Two magazines together, count by count. */
export const plus = (a: Magazine, b: Magazine): Magazine => {
  const sum = {...a};
  for (const key of Object.keys(b) as (keyof Magazine)[]) {
    sum[key] = (a[key] ?? 0) + (b[key] ?? 0);
  }
  return sum;
};

/**
 * What a mount holds ready to fire, for every mount in the entry. Mirrors the
 * server's `mount_capacity`.
 *
 * A turret with racks in it holds 12 missiles however many racks share it,
 * and one with sandcasters 20 canisters; four of either on a Firmpoint, which
 * is any hull under 100 tons (High Guard pp. 28-29, Core Rulebook p. 168). A
 * barbette holds 25 missiles or 3 torpedoes, a bay twelve salvos. A fixed
 * mount loads as a turret.
 */
export const mountCapacity = (weapon: Weapon, displacement: number): Magazine => {
  const has = (kind: string) => weaponGuns(weapon).some((gun) => gun.kind === kind);
  // One mount's salvo: the count of mounts is applied at the end.
  const salvo = (kind: string) => fullSalvo({...weapon, count: 1}, kind) ?? 0;
  const firmpoint = displacement < 100;
  const mount = weapon.mount;
  let one = EMPTY_MAGAZINE;
  if (mount === "FixedMount" || (typeof mount === "object" && "Turret" in mount)) {
    one = {
      missiles: has("Missile") ? (firmpoint ? 4 : 12) : 0,
      torpedoes: 3 * countOfKind(weapon, "Torpedo"),
      sand: has("Sand") ? (firmpoint ? 4 : 20) : 0,
    };
  } else if (mount === "Barbette") {
    one = {missiles: has("Missile") ? 25 : 0, torpedoes: has("Torpedo") ? 3 : 0, sand: 0};
  } else if (typeof mount === "object" && "Bay" in mount) {
    one = {
      missiles: has("Missile") ? 12 * salvo("Missile") : 0,
      torpedoes: has("Torpedo") ? 12 * salvo("Torpedo") : 0,
      sand: 0,
    };
  }
  const mounts = weaponMounts(weapon);
  return {missiles: one.missiles * mounts, torpedoes: one.torpedoes * mounts, sand: one.sand * mounts};
};

/** Whether a mount holds any munitions at all: a launcher or a sandcaster. */
export const holdsMunitions = (weapon: Weapon, displacement: number): boolean => {
  const capacity = mountCapacity(weapon, displacement);
  return MUNITIONS.some(({key}) => capacity[key] > 0);
};

/** Whether a mount with this load has no free places. */
export const isFull = (capacity: Magazine, loaded: Magazine): boolean =>
  MUNITIONS.every(({key, kind}) => totalOf(loaded, kind) >= capacity[key]);

/**
 * Whether a Reload would put anything in this mount's free places: it is below
 * its load, and stores hold some of what it is missing.
 */
export const canReload = (capacity: Magazine, loaded: Magazine, stores: Magazine): boolean =>
  MUNITIONS.some(({key, kind}) => capacity[key] > totalOf(loaded, kind) && totalOf(stores, kind) > 0);

/** One way to reload a mount. */
export interface ReloadOption {
  /** The type to load it with, or null to fill its free places with what there is. */
  warhead: Warhead | null;
  /** How many of that type are in stores; every type it can take, for null. */
  inStores: number;
}

/**
 * The ways to reload a mount, best first. None means a Reload would do
 * nothing, and one means there is nothing to choose.
 *
 * Asking for a type loads as many of it as the mount can hold, and puts what
 * is in the way back in stores; the rest of the places are filled as if no
 * type had been asked for (the server's `reload_from`). So a mount that is
 * full can still change to another type.
 */
export const reloadOptions = (capacity: Magazine, loaded: Magazine, stores: Magazine): ReloadOption[] => {
  const launchers = MUNITIONS.filter(({key, kind}) => kind !== "Sand" && capacity[key] > 0);
  const options = new Map<Warhead, number>();
  for (const {key, kind} of launchers) {
    for (const {warhead, count} of typesHeld(stores, kind)) {
      if (countOfType(loaded, kind, warhead) < capacity[key]) {
        options.set(warhead, (options.get(warhead) ?? 0) + count);
      }
    }
  }
  const types = [...options].map(([warhead, inStores]) => ({warhead, inStores}));
  if (!canReload(capacity, loaded, stores)) {
    return types;
  }
  const fill = {
    warhead: null,
    inStores: MUNITIONS.reduce((sum, {key, kind}) => sum + (capacity[key] > 0 ? totalOf(stores, kind) : 0), 0),
  };
  // Whether a type asked for would come out as filling the free places does.
  const others = (warhead: Warhead) =>
    launchers.some(({kind}) =>
      [...typesHeld(stores, kind), ...typesHeld(loaded, kind)].some((held) => held.warhead !== warhead),
    );
  if (types.every(({warhead}) => !others(warhead))) {
    return [fill];
  }
  // With nothing loaded there is nothing to top up, only a type to pick.
  const empty = launchers.every(({kind}) => totalOf(loaded, kind) === 0);
  return empty && types.length > 0 ? types : [fill, ...types];
};

/**
 * Gunners beyond the mounts. The crew's gunnery list is index-aligned with
 * the mounts, so its entries past the last are gunners with no mount of
 * their own, free to reload one.
 */
export const spareGunners = (gunnery: number[] | undefined, mounts: number): number =>
  Math.max(0, (gunnery?.length ?? 0) - mounts);

/**
 * Which Reloads are done by a spare gunner: the first `spares` in the order
 * chosen. The rest are done by the mount's own gunner, who then does not
 * fire or defend that round.
 */
export const bySpare = (reloads: number[], spares: number, weaponId: number): boolean => {
  const place = reloads.indexOf(weaponId);
  return place >= 0 && place < spares;
};

/** "6 of 12 missiles", for each munition the mount holds, with the types when not all are standard. */
export const describeLoad = (capacity: Magazine, loaded: Magazine): string =>
  MUNITIONS.filter(({key}) => capacity[key] > 0)
    .map(({key, kind, label}) => {
      const mix = describeMix(loaded, kind);
      return `${totalOf(loaded, kind)} of ${capacity[key]} ${label}${mix == null ? "" : ` · ${mix}`}`;
    })
    .join(", ");

/** "Reload (6 of 12 loaded; 30 in stores)". */
export const reloadLabel = (capacity: Magazine, loaded: Magazine, stores: Magazine): string => {
  const parts = MUNITIONS.filter(({key}) => capacity[key] > 0).map(
    ({key, kind}) => `${totalOf(loaded, kind)} of ${capacity[key]} loaded; ${totalOf(stores, kind)} in stores`,
  );
  return `Reload (${parts.join(" / ")})`;
};

/**
 * Everything a ship of this design carries fresh from the yard, in her mounts
 * and stores together, as the server's `Ship::full_stock` has it.
 *
 * That is what the design states, with the five rounds a railgun spinal comes
 * with, or the usual load for what she is armed with: twelve missiles a rack,
 * three torpedoes a tube and twenty canisters a sandcaster, or a mount's own
 * load where that is more. A ship refitted with `refit` carries at least what
 * her mounts hold.
 */
export const fullStock = (
  design: {magazine?: Magazine; weapons: Weapon[]; displacement: number},
  refit?: Weapon[],
): Magazine => {
  const weapons = refit ?? design.weapons;
  const capacities = weapons.map((weapon) => mountCapacity(weapon, design.displacement));
  const rounds = weapons.filter(
    (weapon) => spinalOf(weapon.mount) != null && weaponGuns(weapon).some(({kind}) => kind === "Railgun"),
  ).length * 5;
  const stated = design.magazine;
  const isStated = stated != null && Object.values(stated).some((count) => count > 0);
  const stock = isStated
    ? {...stated}
    : weapons.reduce((sum, weapon, index) => {
        const usual = (perGun: number, kind: string) => perGun * countOfKind(weapon, kind) * weaponMounts(weapon);
        return plus(sum, {
          missiles: Math.max(capacities[index].missiles, usual(12, "Missile")),
          torpedoes: Math.max(capacities[index].torpedoes, usual(3, "Torpedo")),
          sand: Math.max(capacities[index].sand, usual(20, "Sand")),
        });
      }, EMPTY_MAGAZINE);
  if (rounds > 0) {
    stock.rounds = (stock.rounds ?? 0) + rounds;
  }
  if (refit != null) {
    const loads = capacities.reduce(plus, EMPTY_MAGAZINE);
    for (const {key, kind} of MUNITIONS) {
      stock[key] += Math.max(0, loads[key] - totalOf(stock, kind));
    }
  }
  return stock;
};

/** "24 missiles (18 standard, 6 ion), 40 canisters", or empty for a ship that carries none. */
export const describeStock = (stock: Magazine): string =>
  MUNITIONS.filter(({kind}) => totalOf(stock, kind) > 0)
    .map(({kind, label}) => {
      const mix = describeMix(stock, kind);
      return `${totalOf(stock, kind).toLocaleString()} ${label}${mix == null ? "" : ` (${mix})`}`;
    })
    .join(", ");
