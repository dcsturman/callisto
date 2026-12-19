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
  const {body, height, pull, burn, thrust, red_line, in_orbit} = args.report;
  const left = Math.max(thrust - burn, 0);
  const falling = pull > burn + 1e-6;
  const tone = falling ? "danger" : burn > thrust / 2 ? "warn" : "quiet";
  const km = (metres: number) => Math.round(metres / 1000).toLocaleString();
  const up = `${km(height)} km above ${body}` + (red_line != null ? `, red line ${km(red_line)} km` : "");
  if (in_orbit) {
    const km = Math.round(height / 1000).toLocaleString();
    return (
      <p className="course-banner course-banner-quiet" data-testid="gravity-line">
        <span className="course-banner-headline">In orbit round {body}:</span> {km} km up, falling round it
        with the drive idle.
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
export function CourseGravityLine(args: {gravity: CourseGravity}) {
  const {strongest_pull, planned_thrust, thrust, impact} = args.gravity;
  if (impact != null) {
    return (
      <p className="course-banner course-banner-danger" data-testid="course-gravity">
        <span className="course-banner-headline">Collision course:</span> this course runs into {impact}.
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
