import {Planet, Ship} from "lib/entities";
import {formatKm} from "lib/range";

type Vec3 = [number, number, number];

/** How many of its own radii from a body a ship must be to jump: 100 diameters. */
const LIMIT_IN_RADII = 200;

/** A ship farther from a body than this many times its limit has no business with it. */
const NEARBY = 2;

/** From here on, in metres, a distance reads better in millions of kilometres. */
const MILLIONS_FROM = 1e10;

/** One body's 100-diameter limit, as it stands to one ship. */
export interface JumpLimit {
  planet: Planet;
  /** From the ship to the middle of the body, in metres. */
  distance: number;
  /** Radius of the limit, in metres. */
  radius: number;
  /** From the ship straight out to the limit, in metres; negative once she is clear of it. */
  toGo: number;
}

/** The radius of a body's 100-diameter limit, in metres. */
export const limitRadius = (planet: Planet): number => planet.radius * LIMIT_IN_RADII;

/**
 * Every body's limit as it stands to a ship, the one that most holds her back first.
 *
 * A ship must be clear of all of them to jump, so the first is the one that
 * decides: the limit she is deepest inside, or the one she is nearest to when
 * she is clear of them all.
 */
export const jumpLimits = (position: Vec3, planets: Planet[]): JumpLimit[] =>
  planets
    .map((planet) => {
      const distance = Math.hypot(...planet.position.map((x, i) => x - position[i]));
      const radius = limitRadius(planet);
      return {planet, distance, radius, toGo: radius - distance};
    })
    .sort((a, b) => b.toGo - a.toGo);

/** Whether a ship is inside a limit, or near enough to it to care where it is. */
export const isNearby = (limit: JumpLimit): boolean => limit.distance < limit.radius * NEARBY;

/** The point of a limit nearest the ship, in metres: where flying straight out crosses it. */
export const crossingPoint = (position: Vec3, limit: JumpLimit): Vec3 => {
  const {planet, distance, radius} = limit;
  if (distance === 0) {
    return [planet.position[0] + radius, planet.position[1], planet.position[2]];
  }
  return planet.position.map((x, i) => x + ((position[i] - x) / distance) * radius) as Vec3;
};

/**
 * The ship whose way out is worth showing when nobody has a ship open: of
 * those trying to escape, the one nearest to a limit she is still inside.
 */
export const escapingShip = (ships: Ship[], planets: Planet[]): Ship | null => {
  const [first] = ships
    .filter((ship) => ship.goal === "escape")
    .map((ship) => ({ship, toGo: jumpLimits(ship.position, planets)[0]?.toGo ?? 0}))
    .filter(({toGo}) => toGo > 0)
    .sort((a, b) => a.toGo - b.toGo);
  return first?.ship ?? null;
};

/** A distance in metres as "65,320 km", or "1,023.9 million km" once it is that far. */
export const formatDistance = (metres: number): string =>
  metres >= MILLIONS_FROM ? `${(metres / 1e9).toLocaleString("en-US", {maximumFractionDigits: 1})} million km` : `${formatKm(metres)} km`;
