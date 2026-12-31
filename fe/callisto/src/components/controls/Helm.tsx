import * as React from "react";
import { useEffect, useEffectEvent, useMemo, useState } from "react";
import { FaCompass } from "react-icons/fa";

import { Entity, Ship } from "lib/entities";
import { describeOperation, endsGravCompOff, FlightPlan, landsOn } from "lib/plan";
import { EntitySelector, EntitySelectorType } from "lib/EntitySelector";
import { CourseMode, CourseOrder, CourseTarget } from "lib/flightPath";
import { describeCourse } from "lib/courseMode";
import { isUndetected } from "lib/contacts";
import { G, POSITION_SCALE, TURN_IN_SECONDS } from "lib/universal";
import { plotCourse, setPlan } from "lib/serverManager";
import { useAppSelector } from "state/hooks";
import { usableThrust } from "lib/power";
import { shipWeapons } from "lib/shipDesignTemplates";
import { entitiesSelector, templatesSelector } from "state/serverSlice";
import { SectionTag } from "components/controls/SectionTag";
import { CourseGravityLine } from "components/controls/GravityLine";

/** The stops on the helm's mode slider, in order. */
export const HELM_MODES = ["Navigate", "Toward", "Away", "Orbit", "Land", "Stop", "Manual"] as const;
export type HelmMode = (typeof HELM_MODES)[number];

const MODE_HELP: Record<HelmMode, string> = {
  Navigate: "Meet the target and match its motion, stopping short of it.",
  Toward: "Burn straight at the target as it is now, and keep burning.",
  Away: "Burn straight away from the target as it is now, and keep burning.",
  Orbit: "Work out her whole way into a circular orbit round the target planet: every step goes in the plan, with grav-comp off so the planet's pull bends her path, and it ends with her going round, drive idle.",
  Land: "Come to a stop just above the target planet, straight below you, and set down: the plan ends by setting her down. Streamlined hulls only.",
  Stop: "Brake straight to rest as fast as the drive allows, relative to the system's star: the way to get ready to jump.",
  Manual: "Burn in the direction you give, and keep burning.",
};

type Triple = [string, string, string];

/**
 * The jump shadow's edge, offered as a target beside the ships and planets:
 * the server finds the nearest place clear of every 100-diameter limit. Its
 * position here is a stand-in; the server's is the one used.
 */
const JUMP_SHADOW: Entity = { name: "<Jump shadow>", position: [0, 0, 0], velocity: [0, 0, 0] };

/**
 * Whether the pilot chooses grav-comp for this mode. Orbit and Land work it
 * out burn by burn, and Stop always holds against the pull: with it off the
 * pull would keep her moving, and she would never stop.
 */
const choosesGravComp = (mode: HelmMode) => mode !== "Orbit" && mode !== "Land" && mode !== "Stop";

const GRAV_COMP_HELP =
  "On, the computer burns against every pull so the course keeps the shape it has in empty space, at a cost in thrust. " +
  "Off, her drive makes the course's burns and no more and the pull bends her path, which is how a slingshot round a planet is flown.";

/** A velocity's speed in km/s, to one place. */
const kms = (v: [number, number, number]) => (Math.hypot(...v) / 1000).toFixed(1);
const ZERO: Triple = ["0", "0", "0"];

/** What the pilot has typed, as text so a half-typed number is not lost. */
interface Boxes {
  position: Triple; // km
  velocity: Triple; // m/s
  acceleration: Triple; // G
  standoff: string; // km
  thrust: string; // G
  altitude: string; // km
  manual: Triple; // G
}

type NavigateField = "position" | "velocity" | "acceleration" | "standoff";

const toNumbers = (triple: Triple, scale = 1): [number, number, number] =>
  triple.map((value) => (Number(value) || 0) * scale) as [number, number, number];
const toText = (values: [number, number, number], scale = 1, digits = 3): Triple =>
  values.map((value) => Number((value / scale).toFixed(digits)).toString()) as Triple;

/**
 * The helm: choose a target, slide to what to do about it, adjust the figures,
 * compute, and assign the course if it is what you want.
 *
 * Every course is worked out by the server, gravity and collisions included;
 * picking a target or a mode computes one straight away, and Compute does so
 * again after the figures are changed.
 */
export function Helm(args: { ship: Ship }) {
  const { ship } = args;
  const entities = useAppSelector(entitiesSelector);
  const templates = useAppSelector(templatesSelector);
  const streamlined = templates[ship.design]?.streamlined === true;
  const proposed = useAppSelector((state) => state.ui.proposedPlan);
  const course = proposed != null && (proposed.ship == null || proposed.ship === ship.name) ? proposed : null;

  const [target, setTarget] = useState<string | null>(null);
  const [mode, setMode] = useState<HelmMode>("Navigate");
  const [boxes, setBoxes] = useState<Boxes>({
    position: ZERO,
    velocity: ZERO,
    acceleration: ZERO,
    standoff: "0",
    thrust: "",
    altitude: "",
    manual: ZERO,
  });
  // The Navigate figures the pilot has changed: only these replace what the
  // computer would use, so the rest follow the target as it moves.
  const [edited, setEdited] = useState<Set<NavigateField>>(new Set());
  // Grav-comp: on, the computer burns against the pull so the course keeps
  // its shape; off, the pull bends her path, as a slingshot needs.
  const [gravComp, setGravComp] = useState(true);

  const {usable} = usableThrust(ship, templates[ship.design], shipWeapons(ship, templates));
  const spare = Math.max(0, usable - ship.dodge_thrust - (ship.assist_gunners ? 1 : 0));
  const entity = useMemo(
    () => [...entities.ships, ...entities.planets].find((candidate) => candidate.name === target) ?? null,
    [entities, target],
  );
  const planet = entities.planets.find((candidate) => candidate.name === target) ?? null;
  const blip = useMemo(() => {
    const other = entities.ships.find((candidate) => candidate.name === target);
    return other != null && isUndetected(ship, other);
  }, [entities.ships, target, ship]);

  const courseTarget = (): CourseTarget | null =>
    target === JUMP_SHADOW.name
      ? "JumpShadow"
      : target != null
        ? { Entity: target }
        : { Point: toNumbers(boxes.position, POSITION_SCALE) };

  function order(forMode: HelmMode, withEdits: boolean): CourseOrder {
    switch (forMode) {
      case "Navigate": {
        const overrides: NonNullable<Extract<CourseOrder, { Navigate: unknown }>["Navigate"]["overrides"]> = {};
        if (withEdits && edited.has("position") && target != null) {
          overrides.position = toNumbers(boxes.position, POSITION_SCALE);
        }
        if (withEdits && edited.has("velocity")) overrides.velocity = toNumbers(boxes.velocity);
        if (withEdits && edited.has("acceleration")) overrides.acceleration = toNumbers(boxes.acceleration, G);
        const standoff =
          withEdits && edited.has("standoff") ? (Number(boxes.standoff) || 0) * POSITION_SCALE : undefined;
        return { Navigate: { standoff, overrides } };
      }
      case "Toward":
      case "Away": {
        const thrust = withEdits && boxes.thrust !== "" ? Number(boxes.thrust) || 0 : undefined;
        return forMode === "Toward" ? { Toward: { thrust } } : { Away: { thrust } };
      }
      case "Orbit": {
        const altitude = withEdits && boxes.altitude !== "" ? (Number(boxes.altitude) || 0) * POSITION_SCALE : undefined;
        return { Orbit: { altitude } };
      }
      case "Land":
        return "Land";
      case "Stop":
        return "Stop";
      case "Manual":
        return { Manual: { acceleration: toNumbers(boxes.manual, G) } };
    }
  }

  function compute(forMode: HelmMode = mode, withEdits = true) {
    const needsTarget = forMode === "Navigate" || forMode === "Toward" || forMode === "Away" || forMode === "Orbit" || forMode === "Land";
    plotCourse(ship.name, needsTarget ? courseTarget() : null, order(forMode, withEdits), !gravComp && choosesGravComp(forMode));
  }

  // A new target or mode starts afresh from the computer's own figures and
  // computes straight away, as does the target moving while nothing is edited.
  const where = entity == null ? null : `${entity.position.join(",")}|${entity.velocity.join(",")}`;
  // The boxes are read but do not trigger it: figures wait for Compute.
  const computeAfresh = useEffectEvent(() => {
    if (mode === "Manual" || (mode !== "Stop" && target == null) || ((mode === "Orbit" || mode === "Land") && planet == null)) {
      return;
    }
    compute(mode, edited.size > 0);
  });
  useEffect(() => {
    computeAfresh();
  }, [ship.name, target, mode, where, gravComp]);

  // Fill the Navigate boxes with the computer's figures, leaving the pilot's own.
  useEffect(() => {
    const state = course?.target;
    if (state == null) return;
    setBoxes((now) => ({
      ...now,
      position: edited.has("position") ? now.position : toText(state.position, POSITION_SCALE, 0),
      velocity: edited.has("velocity") ? now.velocity : toText(state.velocity, 1, 1),
      acceleration: edited.has("acceleration") ? now.acceleration : toText(state.acceleration ?? [0, 0, 0], G, 2),
      standoff: edited.has("standoff") ? now.standoff : Math.round(state.standoff / POSITION_SCALE).toString(),
    }));
  }, [course, edited]);

  function chooseTarget(choice: Entity | null) {
    setEdited(new Set());
    setTarget(choice?.name ?? null);
  }

  function chooseMode(next: HelmMode) {
    setEdited(new Set());
    setMode(next);
  }

  function edit(field: NavigateField | "thrust" | "altitude" | "manual", value: Triple | string) {
    setBoxes((now) => ({ ...now, [field]: value }));
    if (field !== "thrust" && field !== "altitude" && field !== "manual") {
      setEdited((now) => new Set(now).add(field));
    }
  }

  const tripleBoxes = (field: "position" | "velocity" | "acceleration" | "manual", label: string) => (
    <label className="control-label">
      {label}
      <div style={{ display: "flex" }} className="coordinate-input">
        {(["x", "y", "z"] as const).map((axis, index) => (
          <input
            key={axis}
            className="control-input"
            name={`${field}-${axis}`}
            aria-label={`${label} ${axis}`}
            type="text"
            value={boxes[field][index]}
            onChange={(event) => {
              const next = [...boxes[field]] as Triple;
              next[index] = event.target.value;
              edit(field, next);
            }}
          />
        ))}
      </div>
    </label>
  );

  const impact = course?.gravity?.impact;
  const pointOnly = target == null && (mode === "Navigate" || mode === "Toward" || mode === "Away");

  return (
    <div className="helm">
      <SectionTag icon={<FaCompass />}>Helm</SectionTag>
      <label className="control-label" style={{ display: "flex" }} data-tutorial="nav-target">
        Target:
        <EntitySelector
          filter={[EntitySelectorType.Ship, EntitySelectorType.Planet]}
          current={target === JUMP_SHADOW.name ? JUMP_SHADOW : target}
          extra={JUMP_SHADOW}
          setChoice={chooseTarget}
          exclude={ship.name}
          observer={ship}
          allowUndetected
          aria-label="Target"
        />
      </label>
      {target == null && <p className="helm-note">No target: a point in space.</p>}
      {target === JUMP_SHADOW.name && (
        <p className="helm-note">
          The nearest place clear of every 100-diameter limit. Navigate there to arrive at rest, ready to jump.
        </p>
      )}

      <div className="helm-mode" data-tutorial="pilot-mode" style={{ "--stops": HELM_MODES.length } as React.CSSProperties}>
        <input
          type="range"
          min={0}
          max={HELM_MODES.length - 1}
          step={1}
          value={HELM_MODES.indexOf(mode)}
          aria-label="Helm mode"
          aria-valuetext={mode}
          onChange={(event) => chooseMode(HELM_MODES[Number(event.target.value)])}
        />
        <div className="helm-mode-stops">
          {HELM_MODES.map((stop) => (
            <button
              key={stop}
              type="button"
              className={stop === mode ? "helm-mode-stop helm-mode-stop-on" : "helm-mode-stop"}
              aria-pressed={stop === mode}
              onClick={() => chooseMode(stop)}>
              {stop}
            </button>
          ))}
        </div>
        <p className="helm-note">{MODE_HELP[mode]}</p>
      </div>
      {choosesGravComp(mode) && (
        <div className="helm-grav-comp" title={GRAV_COMP_HELP}>
          <label>
            <input
              type="checkbox"
              aria-label="Grav-comp"
              checked={gravComp}
              onChange={(event) => setGravComp(event.target.checked)}
            />
            Grav-comp
          </label>
          <p className="helm-note">
            {gravComp
              ? "On: the computer burns against planets' pull, so the course keeps its shape."
              : "Off: planets' pull bends her path. Use it to slingshot."}
          </p>
        </div>
      )}

      <form
        className="target-entry-form"
        onSubmit={(event) => {
          event.preventDefault();
          compute();
        }}>
        {mode === "Navigate" && (
          <div className="target-details-div">
            {tripleBoxes("position", "Target Position (km)")}
            {tripleBoxes("velocity", "Target Velocity (m/s)")}
            {tripleBoxes("acceleration", "Target Accel (G's)")}
            <label className="control-label">
              Standoff (km)
              <div className="coordinate-input">
                <input
                  className="control-input standoff-input"
                  name="standoff"
                  aria-label="Standoff (km)"
                  type="text"
                  value={boxes.standoff}
                  onChange={(event) => edit("standoff", event.target.value)}
                />
              </div>
            </label>
          </div>
        )}
        {pointOnly && mode !== "Navigate" && tripleBoxes("position", "Point (km)")}
        {(mode === "Toward" || mode === "Away") && (
          <label className="control-label">
            Thrust (G)
            <input
              className="control-input"
              name="thrust"
              aria-label="Thrust (G)"
              type="text"
              placeholder={spare.toString()}
              value={boxes.thrust}
              onChange={(event) => edit("thrust", event.target.value)}
            />
          </label>
        )}
        {mode === "Orbit" && planet == null && <p className="helm-note">Orbit needs a planet as its target.</p>}
        {mode === "Orbit" && planet != null && (
          <label className="control-label">
            Altitude (km)
            <input
              className="control-input"
              name="altitude"
              aria-label="Altitude (km)"
              type="text"
              placeholder={Math.round((planet.radius * 0.1) / POSITION_SCALE).toString()}
              value={boxes.altitude}
              onChange={(event) => edit("altitude", event.target.value)}
            />
          </label>
        )}
        {mode === "Land" && planet == null && <p className="helm-note">Land needs a planet as its target.</p>}
        {mode === "Land" && planet != null && !streamlined && (
          <p className="helm-note">Only a streamlined hull can land.</p>
        )}
        {mode === "Manual" && tripleBoxes("manual", "Accel (G's)")}
        <input className="control-input control-button blue-button" type="submit" value="Compute" />
      </form>

      {course != null && (
        <div id="proposed-plan-region" data-tutorial="proposed-plan">
          <h2 className="control-form">Proposed Course</h2>
          {course.target != null && target != null && (
            <CourseBanner mode={course.mode} target={target} blip={blip} />
          )}
          {course.gravity != null && (
            <CourseGravityLine gravity={course.gravity} gravCompOff={!gravComp && choosesGravComp(mode)} />
          )}
          {!gravComp && choosesGravComp(mode) && (
            <p className="helm-note" data-testid="end-speed">
              Speed {kms(ship.velocity)} km/s now, {kms(course.end_velocity)} km/s at the end of the path.
            </p>
          )}
          {impact != null && (
            <p className="course-banner course-banner-danger" data-testid="safeties">
              {ship.safeties_off ? (
                <>
                  <span className="course-banner-headline">Safeties off:</span> she will fly this course into{" "}
                  {impact}.
                </>
              ) : (
                <>
                  <span className="course-banner-headline">Safeties on:</span> the computer will not fly this
                  course into {impact}.
                </>
              )}
            </p>
          )}
          {course.on_orbit_after != null && (
            <p className="helm-note" data-testid="on-orbit-after">
              On orbit in {Math.max(1, Math.ceil(course.on_orbit_after / TURN_IN_SECONDS))} turns: every burn and
              fall is in the plan below.
            </p>
          )}
          <NavigationPlan plan={course.plan} holding={course.gravity != null ? (planet?.name ?? entities.gravity?.[ship.name]?.body) : undefined}
          />
          <button
            className="control-input control-button blue-button"
            disabled={impact != null && !ship.safeties_off}
            onClick={() => setPlan(ship.name, course.plan)}>
            Assign
          </button>
        </div>
      )}
    </div>
  );
}

/**
 * A plan as the pilot reads it: everything she is to do, in order, and then
 * what she does once it is done. Nothing is added to a plan as she flies, so
 * this is all of it.
 *
 * `holding` is the body she is near, where the plan leaves her to coast: her
 * computer holds her against its pull, and the last line says so.
 */
export function NavigationPlan(args: {plan: FlightPlan; holding?: string}) {
  const after =
    endsGravCompOff(args.plan) || landsOn(args.plan) != null
      ? null
      : args.holding != null
        ? `then holds against ${args.holding}'s pull`
        : "then coasts";
  return (
    <>
      {args.plan.map((operation, index) => (
        <div key={`operation-${index}`}>
          <pre className="plan-accel-text">{describeOperation(operation)}</pre>
        </div>
      ))}
      {after != null && (
        <div key="after">
          <pre className="plan-accel-text plan-after-text" data-testid="plan-after">
            {after}
          </pre>
        </div>
      )}
    </>
  );
}

/**
 * Tells the pilot which rung of the navigation ladder their course came from.
 *
 * Inline rather than a modal: a fleeing target gets re-plotted every turn, and
 * a dialog to dismiss every turn would be worse than the error it replaces. An
 * intercept reads quietly; the other two are worth a second look.
 */
export function CourseBanner(args: {
  mode: CourseMode | undefined;
  target: string | null;
  blip: boolean;
}) {
  const {headline, detail} = describeCourse(args.mode, args.target, args.blip);
  const tone = (args.mode ?? "Intercept") === "Intercept" ? "quiet" : "warn";
  return (
    <p className={`course-banner course-banner-${tone}`}>
      <span className="course-banner-headline">{headline}</span> {detail}
    </p>
  );
}
