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
  /**
   * Her red line: the height above that body's surface, in metres, below
   * which its pull is more than her drive. Absent where her drive beats its
   * pull even at the surface, or she cannot burn.
   */
  red_line?: number;
  /**
   * The path she is falling along, when her drive is leaving the pull to act
   * rather than holding against it: how near the surface she comes and how far
   * from it she goes, in metres. `high` is absent where the body does not hold
   * her and she falls on past it.
   */
  falling?: {low: number; high?: number};
}

/** A ship whose plan, flown on, runs her into a body, as the server works it out. */
export interface CollisionWarning {
  /** The body she will hit. */
  body: string;
  /** The turn she hits it in: 1 is the coming turn. */
  turns: number;
  /** Nothing she can do will avoid it. */
  doomed: boolean;
}

/** How many turns ahead the flight computer takes the helm, as the server's `GUARD_LOOKAHEAD`. */
export const GUARD_LOOKAHEAD = 2;
