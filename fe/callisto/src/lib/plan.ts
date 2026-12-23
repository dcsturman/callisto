/**
 * A ship's flight plan: everything she is to do, in order. Mirrors the Rust
 * `FlightPlan` and `Operation`. Nothing is added to it as she flies, so what
 * the pilot reads here is all of it.
 *
 * Accelerations are in G here: `serverManager` converts them from m/s^2 on
 * receipt and back when a plan is sent.
 */

type Vec3 = [number, number, number];

/** A burn with grav-comp on, so held against any pull: an acceleration and the seconds it is held. */
export type Acceleration = [Vec3, number];

/** One thing a plan has her do. A burn with grav-comp on is written as the pair it has always been. */
export type Operation =
  | Acceleration
  /**
   * The same with grav-comp off: her drive adds `acceleration` and no more,
   * so any pull acts on her. With no acceleration her drive is idle and she
   * falls. It lasts `seconds`, or until she is given another plan.
   */
  | {GravCompOff: {acceleration: Vec3; seconds?: number}}
  /** Set down on a body she has been brought to a stop just above. */
  | {SetDown: {body: string}};

export type FlightPlan = Operation[];

/** A plan that does nothing: she coasts, held against any pull. */
export const emptyPlan = (): FlightPlan => [[[0, 0, 0], 0]];

const isBurn = (op: Operation): op is Acceleration => Array.isArray(op);

/** What her drive adds while `op` is done, in G: nothing for a setting down. */
export const accelerationOf = (op: Operation | null | undefined): Vec3 => {
  if (op == null) {
    return [0, 0, 0];
  }
  if (isBurn(op)) {
    return op[0];
  }
  return "GravCompOff" in op ? op.GravCompOff.acceleration : [0, 0, 0];
};

/** How long `op` takes, in seconds: `null` for one with no end. */
export const secondsOf = (op: Operation): number | null => {
  if (isBurn(op)) {
    return op[1];
  }
  if ("GravCompOff" in op) {
    return op.GravCompOff.seconds ?? null;
  }
  return 0;
};

/** Grav-comp is off while `op` is done: the pull is left to act, rather than burned against. */
export const gravCompOff = (op: Operation): boolean => !isBurn(op) && "GravCompOff" in op;

/** The body the plan ends by setting her down on, if it does. */
export const landsOn = (plan: FlightPlan): string | undefined =>
  plan.flatMap((op) => (!isBurn(op) && "SetDown" in op ? [op.SetDown.body] : []))[0];

/** The plan ends with grav-comp off until she is given another: a ship in orbit, or on her way to one. */
export const endsGravCompOff = (plan: FlightPlan): boolean => {
  const last = plan[plan.length - 1];
  return last != null && gravCompOff(last) && secondsOf(last) == null;
};

/** Whether her drive burns at all in the plan's first `seconds`. */
export const burnsWithin = (plan: FlightPlan, seconds: number): boolean => {
  let start = 0;
  for (const op of plan) {
    const lasts = secondsOf(op) ?? Infinity;
    if (start < seconds && lasts > 0 && Math.hypot(...accelerationOf(op)) > 0) {
      return true;
    }
    start += lasts;
  }
  return false;
};

/** The loudest of the plan's first two burns, in G: what the engine counts as her thrust. */
export const loudestBurn = (plan: FlightPlan): number =>
  Math.max(0, ...plan.slice(0, 2).map((op) => Math.hypot(...accelerationOf(op))));

/** `plan` with every acceleration multiplied by `factor`: between G and m/s^2. */
export const scalePlan = (plan: (Operation | null)[], factor: number): FlightPlan => {
  const scale = (a: Vec3): Vec3 => [a[0] * factor, a[1] * factor, a[2] * factor];
  return plan.flatMap((op): Operation[] => {
    if (op == null) {
      return [];
    }
    if (isBurn(op)) {
      return [[scale(op[0]), op[1]]];
    }
    if ("GravCompOff" in op) {
      return [{GravCompOff: {...op.GravCompOff, acceleration: scale(op.GravCompOff.acceleration)}}];
    }
    return [op];
  });
};

/** One line saying what `op` has her do, for the plan as the pilot reads it. */
export const describeOperation = (op: Operation): string => {
  // How long it lasts: "then" for one with no end, which is always the last.
  const lasting = (seconds: number | null) =>
    seconds == null ? "then" : `${seconds.toFixed(0).padStart(4, " ")}s`;
  const burn = (a: Vec3, seconds: number | null) => {
    // Rounded so a copied acceleration is never over her limit.
    const ax = a[0].toFixed(2).padStart(5, " ");
    const ay = a[1].toFixed(2).padStart(6, " ");
    const az = a[2].toFixed(2).padStart(6, " ");
    return `${lasting(seconds)} @ (${ax},${ay},${az})`;
  };
  if (isBurn(op)) {
    return burn(op[0], op[1]);
  }
  if ("GravCompOff" in op) {
    const {acceleration, seconds} = op.GravCompOff;
    return Math.hypot(...acceleration) > 0
      ? `${burn(acceleration, seconds ?? null)} grav-comp off`
      : `${lasting(seconds ?? null)} drive idle, grav-comp off`;
  }
  return `then sets down on ${op.SetDown.body}`;
};
