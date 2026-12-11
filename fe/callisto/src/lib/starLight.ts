import type { Planet } from "lib/entities";
import { SCALE } from "lib/universal";

/** At or above this a body is a star: about a brown dwarf, 0.05 Suns. */
export const STAR_MASS_KG = 1e29;

/** Where the scene's light sits, in scene units, when a scenario has no star:
 *  Sol's Sun as seen from an Earth at the origin. */
const DEFAULT_POSITION: [number, number, number] = [-148e3, 10, 10];
const DEFAULT_COLOUR = "#fff7cd";

/**
 * The scene's one light: at the scenario's heaviest star, in that star's
 * colour when it has a plain one. Strength stays the same for every star --
 * it is set for readable planets, not for physics.
 */
export function starLight(planets: Planet[]): {
  position: [number, number, number];
  color: string;
} {
  const star = planets
    .filter((planet) => planet.mass >= STAR_MASS_KG)
    .reduce<Planet | null>((heaviest, planet) => (heaviest == null || planet.mass > heaviest.mass ? planet : heaviest), null);
  if (star == null) {
    return { position: DEFAULT_POSITION, color: DEFAULT_COLOUR };
  }
  return {
    position: star.position.map((x) => x * SCALE) as [number, number, number],
    color: star.color.startsWith("#") ? star.color : DEFAULT_COLOUR,
  };
}
