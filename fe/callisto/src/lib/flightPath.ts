import type {CourseGravity} from "generated/CourseGravity";
import type {CourseMsg} from "generated/CourseMsg";
import type {CourseOrder} from "generated/CourseOrder";
import type {CourseTarget} from "generated/CourseTarget";
import type {CourseTargetState} from "generated/CourseTargetState";
import type {PathMode} from "generated/PathMode";

export type {CourseGravity, CourseOrder, CourseTarget, CourseTargetState};
export type {Acceleration} from "lib/plan";

/** Which rung of the navigation computer's ladder produced a plan. */
export type CourseMode = PathMode;

/** A plotted course, as the server sends it. `serverManager` puts its plan in G. */
export type FlightPath = CourseMsg;
