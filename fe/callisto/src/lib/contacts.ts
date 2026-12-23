import { Ship } from "./entities";
import { RANGE_BANDS } from "./universal";

/**
 * Whether `observer` currently detects the ship named `targetName`.
 *
 * `contacts` is omitted from the wire when empty, so an absent list means the
 * ship detects nothing rather than "unknown" -- a blind ship is a real state
 * and has to be representable. A ship always "detects" itself.
 */
export const hasContact = (
  observer: Ship | null | undefined,
  target: Ship,
): boolean => {
  if (observer == null) {
    return true;
  }
  if (observer.name === target.name) {
    return true;
  }
  // A squadron shares a plot as a matter of course, so team-mates never have to
  // be found. Mirrors `Ship::detects` on the server -- if these two disagree,
  // the display says one thing and the rules do another.
  if (observer.team != null && observer.team === target.team) {
    return true;
  }
  return (observer.contacts ?? []).includes(target.name);
};

/**
 * Who is looking: one ship's console, a whole team (Fleet Command, seeing
 * what any of its ships has found), or nobody in particular (the referee,
 * who sees everything).
 */
export type Viewer = { ship: Ship } | { team: string } | null;

/**
 * Whether `viewer` cannot see `target`. A team sees its own ships and
 * whatever any of them holds a contact on: the combined picture.
 */
export const isUndetectedBy = (viewer: Viewer, target: Ship, ships: Ship[]): boolean => {
  if (viewer == null) {
    return false;
  }
  if ("ship" in viewer) {
    return isUndetected(viewer.ship, target);
  }
  return (
    target.team !== viewer.team &&
    !ships.some((ship) => ship.team === viewer.team && (ship.contacts ?? []).includes(target.name))
  );
};

/**
 * {@link isUndetectedBy} for many targets at once: the team's combined
 * picture is gathered once, rather than every team-mate's contacts being read
 * again for each ship asked about.
 */
export const undetectedTest = (viewer: Viewer, ships: Ship[]): ((target: Ship) => boolean) => {
  if (viewer == null) {
    return () => false;
  }
  if ("ship" in viewer) {
    return (target) => isUndetected(viewer.ship, target);
  }
  const seen = new Set(
    ships.filter((ship) => ship.team === viewer.team).flatMap((ship) => ship.contacts ?? []),
  );
  return (target) => target.team !== viewer.team && !seen.has(target.name);
};

/** Whether `ship` is the viewer's own: their ship, or one of their team's. */
export const isViewersOwn = (viewer: Viewer, ship: Ship): boolean =>
  viewer != null && ("ship" in viewer ? viewer.ship.name === ship.name : ship.team === viewer.team);

/**
 * Whether a ship should be shown and acted on as undetected.
 *
 * Gating is always relative to the ship whose console is open, not to the
 * logged-in player: in a single-ship view that is your ship, and in the GM's
 * all-ships view it is whichever ship is currently being commanded. Either way
 * the question "can this ship shoot that one" has the same answer.
 *
 * With no ship selected at all there is nobody to be blind, so nothing is
 * dimmed.
 */
export const isUndetected = (
  observer: Ship | null | undefined,
  target: Ship,
): boolean => observer != null && !hasContact(observer, target);

/**
 * The edge of Distant, in metres: 50,000 km.
 *
 * Past it, High Guard has everything as undifferentiated blips, so there is
 * nothing to find and no point offering to look.
 */
const DISTANT_METRES = RANGE_BANDS[RANGE_BANDS.length - 1];

/** Whether `target` is close enough to `observer` to be found at all. */
export const withinDistant = (observer: Ship, target: Ship): boolean => {
  const [ax, ay, az] = observer.position;
  const [bx, by, bz] = target.position;
  const dx = ax - bx;
  const dy = ay - by;
  const dz = az - bz;
  return Math.sqrt(dx * dx + dy * dy + dz * dz) <= DISTANT_METRES;
};

/**
 * Whether two ships are on the same side.
 *
 * Used to keep team-mates out of the menus for actions there is no reason to
 * take against them -- locking or jamming your own wingman -- in the same
 * spirit as hiding ships you cannot see. Unaligned ships share no side, not
 * even with each other.
 */
export const sameSide = (a: Ship, b: Ship): boolean =>
  a.team != null && a.team === b.team;
