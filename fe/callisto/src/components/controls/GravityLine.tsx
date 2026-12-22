import * as React from "react";
import {CollisionWarning, GravityReport, GUARD_LOOKAHEAD} from "lib/gravity";
import {CourseGravity} from "lib/flightPath";

/**
 * What gravity is costing the ship: the body pulling on her, the burn her
 * computer is making against it, and the thrust that leaves to manoeuvre
 * with. Lifted once the burn takes more than half her drive, and red when the
 * drive cannot hold her and she is falling.
 */
export function GravityLine(args: {report: GravityReport}) {
  const {body, height, pull, burn, thrust, red_line, falling: path} = args.report;
  const left = Math.max(thrust - burn, 0);
  const falling = pull > burn + 1e-6;
  const tone = falling ? "danger" : burn > thrust / 2 ? "warn" : "quiet";
  const km = (metres: number) => Math.round(metres / 1000).toLocaleString();
  const up = `${km(height)} km above ${body}` + (red_line != null ? `, red line ${km(red_line)} km` : "");
  // Grav-comp is off, so the pull is left to act: an orbit, or the fall onto one.
  // The path says where the fall takes her; one that meets the ground is the
  // collision warning's to shout about.
  if (path != null && thrust > 0) {
    const where =
      path.high == null
        ? `passing it, no lower than ${km(path.low)} km, and not held by it`
        : Math.abs(path.high - path.low) < 0.05 * (path.high + path.low)
          ? `in orbit, ${km(path.low)} to ${km(path.high)} km up`
          : `between ${km(path.low)} and ${km(path.high)} km up`;
    return (
      <p className="course-banner course-banner-quiet" data-testid="gravity-line">
        <span className="course-banner-headline">Grav-comp off round {body}:</span> {where}; now {km(height)} km up,
        no counter-burn.
      </p>
    );
  }
  const headline = falling ? `Falling toward ${body}` : `Holding against ${body}`;
  const detail = falling
    ? `${pull.toFixed(2)} G of pull, ${burn.toFixed(2)} G of drive to fight it; ${up}.`
    : `counter-burn ${burn.toFixed(2)} G, ${left.toFixed(2)} of ${thrust.toFixed(2)} G left to manoeuvre; ${up}.`;
  return (
    <p className={`course-banner course-banner-${tone}`} data-testid="gravity-line">
      <span className="course-banner-headline">{headline}:</span> {detail}
    </p>
  );
}

/**
 * What gravity does to a proposed course: how much of the drive holding
 * against the pull takes, and so what the course was planned with. Red when
 * the course runs into a body.
 */
export function CourseGravityLine(args: {gravity: CourseGravity; gravCompOff?: boolean}) {
  const {strongest_pull, planned_thrust, thrust, impact} = args.gravity;
  if (impact != null) {
    return (
      <p className="course-banner course-banner-danger" data-testid="course-gravity">
        <span className="course-banner-headline">Collision course:</span> this course runs into {impact}.
      </p>
    );
  }
  if (args.gravCompOff) {
    return (
      <p className="course-banner course-banner-quiet" data-testid="course-gravity">
        <span className="course-banner-headline">Grav-comp off:</span> up to {strongest_pull.toFixed(2)} G of pull
        bends her path; all {thrust.toFixed(2)} G of her drive is hers.
      </p>
    );
  }
  const tone = planned_thrust < thrust / 2 ? "warn" : "quiet";
  return (
    <p className={`course-banner course-banner-${tone}`} data-testid="course-gravity">
      <span className="course-banner-headline">Gravity:</span> planned at {planned_thrust.toFixed(2)} of{" "}
      {thrust.toFixed(2)} G; up to {strongest_pull.toFixed(2)} G goes to holding against the pull.
    </p>
  );
}

/**
 * A coming crash: which body, how soon, and what will be done about it. With
 * the safeties on the computer takes the helm when the crash is
 * `GUARD_LOOKAHEAD` turns off; until then the pilot is warned. Red once the
 * computer is acting, the safeties are off, or nothing will save her.
 */
export function CollisionLine(args: {warning: CollisionWarning; safetiesOff: boolean}) {
  const {body, turns, doomed} = args.warning;
  const when = turns <= 1 ? "this turn" : `in ${turns} turns`;
  let headline: string;
  let detail: string;
  if (doomed) {
    headline = `Going in`;
    detail = `she will hit ${body} ${when}, and nothing she can do will avoid it.`;
  } else if (args.safetiesOff) {
    headline = `Collision course`;
    detail = `${body} ${when}, and the safeties are off.`;
  } else if (turns <= GUARD_LOOKAHEAD) {
    headline = `Collision course`;
    detail = `${body} ${when}: the computer is taking the helm.`;
  } else {
    headline = `Collision course`;
    detail = `${body} ${when}. The computer will take the helm ${GUARD_LOOKAHEAD} turns out if the course stands.`;
  }
  const tone = doomed || args.safetiesOff || turns <= GUARD_LOOKAHEAD ? "danger" : "warn";
  return (
    <p className={`course-banner course-banner-${tone}`} data-testid="collision-line">
      <span className="course-banner-headline">{headline}:</span> {detail}
    </p>
  );
}

/**
 * A ship down on a planet, or on her way down: landed, she rests there with
 * her drive idle until a new plan lifts her off.
 */
export function LandingLine(args: {landed?: string; landing?: string}) {
  if (args.landed != null) {
    return (
      <p className="course-banner course-banner-quiet" data-testid="landing-line">
        <span className="course-banner-headline">Landed on {args.landed}:</span> drive idle, and hard to find. Assign a
        plan to lift off.
      </p>
    );
  }
  return (
    <p className="course-banner course-banner-quiet" data-testid="landing-line">
      <span className="course-banner-headline">Landing on {args.landing}:</span> the computer will stop her just above
      the ground and set her down.
    </p>
  );
}
