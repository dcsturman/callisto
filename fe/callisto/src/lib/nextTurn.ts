/**
 * Where a ship will be at the end of next turn if she flies her plan, as the
 * server works it out by flying the turn on a copy of her. Each point is
 * relative to where she is now, in metres.
 */
export interface NextTurn {
  /** Coasting: her drive and the planets left out. */
  coast: [number, number, number];
  /** Her plan with the planets left out. */
  planned: [number, number, number];
  /** Her plan flown among the planets: where she will really be. */
  flown: [number, number, number];
  /** The body she will crash into on the way, if any; `flown` is then the point of impact. */
  impact?: string;
}

export interface Segment {
  start: [number, number, number];
  end: [number, number, number];
  color: string;
}

/** Velocity, as the ship's course lines have always shown it. */
export const COAST_COLOR = "red";
/** Her planned burn. */
export const BURN_COLOR = "green";
/** The pull her drive cannot cancel. */
export const PULL_COLOR = "#ffb000";
/** A course that ends in a surface. */
export const IMPACT_COLOR = "#ff2a2a";

/** Lines shorter than this, in metres, are not drawn: the drive holds the course. */
const NEGLIGIBLE = 1_000;

function distance(
  a: [number, number, number],
  b: [number, number, number],
): number {
  return Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
}

/**
 * The lines that show a ship's next turn: coasting, then her burn, then the
 * part of the planets' pull her drive cannot cancel. A line too short to see
 * is left out; one that ends in a surface is drawn in the impact colour.
 */
export function nextTurnSegments(next: NextTurn): Segment[] {
  const origin: [number, number, number] = [0, 0, 0];
  const segments: Segment[] = [];
  if (distance(origin, next.coast) > NEGLIGIBLE) {
    segments.push({ start: origin, end: next.coast, color: COAST_COLOR });
  }
  if (distance(next.coast, next.planned) > NEGLIGIBLE) {
    segments.push({ start: next.coast, end: next.planned, color: BURN_COLOR });
  }
  if (next.impact != null || distance(next.planned, next.flown) > NEGLIGIBLE) {
    segments.push({
      start: next.planned,
      end: next.flown,
      color: next.impact != null ? IMPACT_COLOR : PULL_COLOR,
    });
  }
  return segments;
}
