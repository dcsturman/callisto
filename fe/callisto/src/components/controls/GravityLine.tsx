import * as React from "react";
import {GravityReport} from "lib/gravity";
import {CourseGravity} from "lib/flightPath";

/**
 * What gravity is costing the ship: the body pulling on her, the burn her
 * computer is making against it, and the thrust that leaves to manoeuvre
 * with. Lifted once the burn takes more than half her drive, and red when the
 * drive cannot hold her and she is falling.
 */
export function GravityLine(args: {report: GravityReport}) {
  const {body, height, pull, burn, thrust} = args.report;
  const left = Math.max(thrust - burn, 0);
  const falling = pull > burn + 1e-6;
  const tone = falling ? "danger" : burn > thrust / 2 ? "warn" : "quiet";
  const up = `${Math.round(height / 1000).toLocaleString()} km above ${body}`;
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
