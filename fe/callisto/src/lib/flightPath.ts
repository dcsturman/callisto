import {FlightPlan} from "lib/plan";

export type {Acceleration} from "lib/plan";

/**
 * Which rung of the navigation computer's ladder produced a plan. Mirrors the
 * Rust `PathMode`. Absent from anything sent before the ladder existed, and
 * every such plan was a rendezvous.
 */
export type CourseMode = "Intercept" | "Pursuit" | "Shadow";

export interface FlightPath {
  path: [number, number, number][];
  end_velocity: [number, number, number];
  plan: FlightPlan;
  mode?: CourseMode;
  /** What gravity did to the course. Absent where no body pulls on the way. */
  gravity?: CourseGravity;
  /** The ship the course is for. */
  ship?: string;
  /** For a Navigate order: the target as the computer took it, in metres, m/s and m/s^2. */
  target?: CourseTargetState;
  /** For an Orbit order: when the plan has her on the orbit, in seconds from now. */
  on_orbit_after?: number;
}

/** The target as the navigation computer took it for a Navigate order. */
export interface CourseTargetState {
  position: [number, number, number];
  velocity: [number, number, number];
  /** Absent where the pilot's sensors cannot tell what the target is burning. */
  acceleration?: [number, number, number];
  /** How far short of the target the course ends, in metres. */
  standoff: number;
}

/** What a course is plotted to: a ship or planet by name, or a point in metres. */
/**
 * What a course is plotted to: a ship or planet, a point, or the jump shadow's
 * edge, the nearest place clear of every 100-diameter limit, which the server
 * works out.
 */
export type CourseTarget = { Entity: string } | { Point: [number, number, number] } | "JumpShadow";

/** What the pilot asks of the navigation computer; SI units throughout. */
export type CourseOrder =
  | {
      Navigate: {
        standoff?: number;
        overrides?: {
          position?: [number, number, number];
          velocity?: [number, number, number];
          acceleration?: [number, number, number];
        };
      };
    }
  | { Toward: { thrust?: number } }
  | { Away: { thrust?: number } }
  | { Orbit: { altitude?: number } }
  | "Land"
  | "Stop"
  | { Manual: { acceleration: [number, number, number] } };

/** What gravity did to a plotted course, as the server worked it out. */
export interface CourseGravity {
  /** The strongest pull, in G, the course flies through. */
  strongest_pull: number;
  /** The thrust, in G, the course was planned with: her drive less what holding against that pull takes. */
  planned_thrust: number;
  /** Her drive's thrust, in G. */
  thrust: number;
  /** The body the course runs into, if it does; the path stops there. */
  impact?: string;
}

export const createFlightPath = (
  path: [number, number, number][],
  end_velocity: [number, number, number],
  plan: FlightPlan
): FlightPath => {
  return {path, end_velocity, plan};
};