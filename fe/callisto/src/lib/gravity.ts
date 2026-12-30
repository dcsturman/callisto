import type {CollisionWarning} from "generated/CollisionWarning";
import type {GravityReport} from "generated/GravityReport";

export type {CollisionWarning, GravityReport};

/** How many turns ahead the flight computer takes the helm, as the server's `GUARD_LOOKAHEAD`. */
export const GUARD_LOOKAHEAD = 2;
