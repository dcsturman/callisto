/**
 * The pull of planets on a ship where she is, and what holding against it
 * costs her. The server works it out from the planets' masses as it sends the
 * world (see `EntityList.gravity`); nothing here recomputes it.
 */
export interface GravityReport {
  /** The body pulling hardest on her. */
  body: string;
  /** Her height above that body's surface, in metres. */
  height: number;
  /** The pull of every body together, in G. */
  pull: number;
  /** The counter-burn her computer makes to hold her course, in G: the pull, or all her drive has. */
  burn: number;
  /** The thrust she has before the counter-burn, in G. */
  thrust: number;
}
