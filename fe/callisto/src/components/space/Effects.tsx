import * as React from "react";
import { ShipNameTag, ShipRef } from "components/controls/ShipNameTag";
import {useCallback, useMemo, useRef, useState} from "react";
import * as THREE from "three";
import { useFrame } from "@react-three/fiber";
import { BURST_MS, burstProgress, Look, lookAlong, Step } from "lib/effectTiming";
import { scaleVector } from "lib/Util";
import { SCALE } from "lib/universal";
import { findShip } from "lib/entities";
import { teamLabelColor } from "lib/teams";
import { Tooltip } from "react-tooltip";

import { useAppSelector, useAppDispatch } from "state/hooks";
import {
  setShowResults,
  removeEvent,
  clearMessageEvents,
  toggleResultShip,
  toggleResultCategory,
  clearResultFilters,
  setResultsView,
  showShipResults,
} from "state/uiSlice";
import { RoundSummaryView } from "components/space/RoundSummary";
import { messageStyle, messageRole, roleStyle, MessageRole } from "lib/messages";
import {entitiesSelector} from "state/serverSlice";


const SHIP_IMPACT = "ShipImpact";
const EXHAUSTED_MISSILE = "ExhaustedMissile";
const SHIP_DESTROYED = "ShipDestroyed";
const BEAM_HIT = "BeamHit";
const MESSAGE_EVENT = "Message";

const MISSILE_HIT_COLOR: [number, number, number] = [1.0, 0, 0];
const MISSILE_EXHAUSTED_COLOR: [number, number, number] = [0.65, 0.68, 0.72];
// Orange, so a beam hit reads apart from a missile hit (red).
const BEAM_HIT_COLOR: [number, number, number] = [1.0, 0.55, 0];

// A ship coming apart: white-hot at the centre, fire behind it, and a shell
// that carries on outwards. Nothing else on the board is white, so it does
// not need the old flat blue to tell it from a missile hit.
const SHIP_DESTROYED_FLASH = "#fff4d6";
const SHIP_DESTROYED_FIRE = "#ff7a28";
const SHIP_DESTROYED_SHELL = "#ff4418";

/** The sphere a ship draws as, and the unit every effect is sized in. */
const SHIP_MARKER = 0.2;
/** A hit, in ship markers: big enough to see, small enough to leave the
 *  ship under it visible. */
const HIT_BURST = 3.0;
/** A beam's own hit is smaller, so the beam that caused it still reads. */
const BEAM_BURST = 2.0;
/** A missile going dark is not a hit, and should not flash like one. */
const EXHAUSTED_BURST = 1.5;

// A laser is instantaneous in fiction, but one that clears the screen in a few
// frames is one nobody sees -- particularly a referee watching the whole board.
// It holds at full strength, then fades.
const BEAM_HOLD_MS = 1800;
const BEAM_FADE_MS = 700;
// The beam's radius as a fraction of its own length, so it stays visible
// whether the shot crosses a screen or a pixel. A WebGL line is one pixel wide
// whatever `linewidth` says, which is why this is a solid body rather than one.
const BEAM_RADIUS_FRACTION = 0.004;

// The three layers of a ship coming apart. Each starts at its FROM look and
// moves through its steps.
const FLASH_FROM: Look = { scale: 0.4, opacity: 1.0 };
const FLASH_STEPS: Step[] = [
  { scale: 3.0, opacity: 0.9, ms: 170 },
  { scale: 4.0, opacity: 0.0, ms: 170 },
];
const FIREBALL_FROM: Look = { scale: 0.3, opacity: 0.95 };
const FIREBALL_STEPS: Step[] = [
  { scale: 5.0, opacity: 0.7, ms: 650 },
  { scale: 8.0, opacity: 0.0, ms: 650 },
];
const SHELL_FROM: Look = { scale: 1.0, opacity: 0.45 };
const SHELL_DELAY_MS = 120;
const SHELL_MS = 2600;
const SHELL_STEPS: Step[] = [{ scale: 14.0, opacity: 0.0, ms: SHELL_MS }];

/**
 * A ship named in a result: who it was, and the side it was on when the line
 * was written.
 *
 * The team travels with the message because a ship destroyed this round is
 * gone from the entity list by the time its results are read -- and those are
 * the lines that matter most.
 */
export type { ShipRef } from "components/controls/ShipNameTag";

export interface Event {
  /** Set on receipt; unique across rounds. */
  id?: number,
  /** The round this result resolved. Set on receipt from its batch. */
  round?: number,
  kind: string,
  content: string | null,
  // Will only have one of position or target. Position is a concrete position
  // while target is the name of a target.
  position: [number, number, number] | null,
  /**
   * The visual kinds carry a ship's name here; a Message carries the ship its
   * sentence acts on, with the side it was on. One key, two shapes, because
   * both come up the same channel.
   */
  target: string | ShipRef | null,
  origin: [number, number, number] | null,
  // Message events only. `category` drives the colour in the results log;
  // `ship` is the subject of the sentence -- the attacker for an attack, the
  // ship taking it for damage. Both optional: the visual event kinds carry
  // neither, and an older server sends messages without them.
  category?: string,
  /** Message events: the subject of the sentence, substituted for `%s`. */
  ship?: ShipRef | null,
  /** Message events: a third ship the sentence names, substituted for `%c`. */
  contact?: ShipRef | null,
  /**
   * The arithmetic behind the line -- "roll 7 + leadership 4 = 11 vs 8" --
   * kept out of the sentence and shown on a hover.
   */
  roll?: string | null,
  /**
   * Whether the check this message reports passed. Absent on the many
   * messages that state something rather than resolve something -- a missile
   * launch, a range band -- which the log leaves unmarked.
   */
  succeeded?: boolean | null
}

export const createEvent = (kind: string, content: string | null, position: [number, number, number] | null, target: string | null, origin: [number, number, number] | null) => {
  return {kind, content, position, target, origin};
};

export const defaultEvent = () => {
  return createEvent("", null, null, null, null);
};

type EffectMesh = THREE.Mesh<THREE.BufferGeometry, THREE.Material>;

/** Give a mesh the look its effect has reached. */
function show(mesh: EffectMesh | null, look: Look) {
  if (mesh != null) {
    mesh.scale.setScalar(look.scale);
    mesh.material.opacity = look.opacity;
  }
}

/**
 * Run an effect by the real clock, from the first frame it is drawn in.
 *
 * The time comes from the clock, not from counting frames, so an effect ends
 * on time however slowly a big battle draws.
 *
 * `draw` gets the milliseconds since the effect began, once a frame. The first
 * frame at or past `lasts` milliseconds draws the end of the effect and calls
 * `cleanupFn`, once.
 */
function useTimedEffect(lasts: number, draw: (elapsed: number) => void, cleanupFn: () => void) {
  const began = useRef<number | null>(null);
  const done = useRef(false);

  useFrame(() => {
    if (done.current) {
      return;
    }
    const now = performance.now();
    began.current ??= now;
    const elapsed = now - began.current;
    draw(Math.min(elapsed, lasts));
    if (elapsed >= lasts) {
      done.current = true;
      cleanupFn();
    }
  });
}

/**
 * A hit, as an expanding bubble that fades.
 *
 * `radius` is where it stops, in ship markers -- a ship draws as a sphere of
 * SHIP_MARKER units, and a burst is only legible against that. It used to
 * expand to 5 units whatever was happening, twenty-five times the ship it
 * was going off next to, which at the ranges a boarding action or an ambush
 * is fought at swallowed the whole engagement and hid the beam that caused
 * it.
 */
export function Explosion(args: {
  center: [number, number, number];
  color: [number, number, number];
  cleanupFn: () => void;
  radius?: number;
}) {
  const mesh = useRef<EffectMesh>(null);
  const radius = args.radius ?? HIT_BURST;
  useTimedEffect(
    BURST_MS,
    (elapsed) => {
      const progress = burstProgress(elapsed);
      show(mesh.current, { scale: radius * progress, opacity: 1 - progress });
    },
    args.cleanupFn
  );

  return (
    <mesh ref={mesh} scale={0} position={scaleVector(args.center, SCALE)}>
      <sphereGeometry args={[SHIP_MARKER]} />
      <meshStandardMaterial transparent={true} color={args.color} />
    </mesh>
  );
}

/**
 * A ship coming apart, in three layers that outlive each other: a white-hot
 * flash, a fireball behind it, and a shell that keeps going after both have
 * gone. It runs about three seconds, where a hit is gone in half of one, and
 * it is the one effect on the board worth stopping to watch.
 *
 * Additive blending on the first two, so where they overlap they burn out to
 * white the way an explosion does rather than turning muddy.
 */
export function ShipExplosion(args: {
  center: [number, number, number];
  cleanupFn: () => void;
}) {
  const at = scaleVector(args.center, SCALE);

  const flash = useRef<EffectMesh>(null);
  const fireball = useRef<EffectMesh>(null);
  const shell = useRef<EffectMesh>(null);

  // The shell is the last to go, so it sets how long the whole effect lasts.
  useTimedEffect(
    SHELL_DELAY_MS + SHELL_MS,
    (elapsed) => {
      show(flash.current, lookAlong(FLASH_FROM, FLASH_STEPS, elapsed));
      show(fireball.current, lookAlong(FIREBALL_FROM, FIREBALL_STEPS, elapsed));
      show(shell.current, lookAlong(SHELL_FROM, SHELL_STEPS, elapsed - SHELL_DELAY_MS));
    },
    args.cleanupFn
  );

  return (
    <>
      <mesh ref={shell} scale={0} position={at}>
        <sphereGeometry args={[SHIP_MARKER, 24, 16]} />
        <meshBasicMaterial
          transparent={true}
          color={SHIP_DESTROYED_SHELL}
          depthWrite={false}
        />
      </mesh>
      <mesh ref={fireball} scale={0} position={at}>
        <sphereGeometry args={[SHIP_MARKER, 24, 16]} />
        <meshBasicMaterial
          transparent={true}
          color={SHIP_DESTROYED_FIRE}
          blending={THREE.AdditiveBlending}
          depthWrite={false}
        />
      </mesh>
      <mesh ref={flash} scale={0} position={at}>
        <sphereGeometry args={[SHIP_MARKER, 24, 16]} />
        <meshBasicMaterial
          transparent={true}
          color={SHIP_DESTROYED_FLASH}
          blending={THREE.AdditiveBlending}
          depthWrite={false}
        />
      </mesh>
    </>
  );
}

export function Beam(args: {
  origin: [number, number, number];
  end: [number, number, number];
  color: [number, number, number];
  cleanupFn: () => void;
}) {
  // A cylinder from the firing ship to where the shot landed: built along Y,
  // then turned to point down the line of fire.
  const { center, quaternion, length } = useMemo(() => {
    const from = new THREE.Vector3(...scaleVector(args.origin, SCALE));
    const to = new THREE.Vector3(...scaleVector(args.end, SCALE));
    const along = new THREE.Vector3().subVectors(to, from);
    return {
      center: new THREE.Vector3().addVectors(from, to).multiplyScalar(0.5),
      quaternion: new THREE.Quaternion().setFromUnitVectors(
        new THREE.Vector3(0, 1, 0),
        along.clone().normalize()
      ),
      length: along.length(),
    };
  }, [args.origin, args.end]);

  const mesh = useRef<EffectMesh>(null);
  useTimedEffect(
    BEAM_HOLD_MS + BEAM_FADE_MS,
    (elapsed) => {
      const faded = Math.max(0, elapsed - BEAM_HOLD_MS) / BEAM_FADE_MS;
      show(mesh.current, { scale: 1, opacity: 1 - faded });
    },
    args.cleanupFn
  );

  const radius = length * BEAM_RADIUS_FRACTION;

  return (
    <mesh ref={mesh} position={center} quaternion={quaternion}>
      <cylinderGeometry args={[radius, radius, length, 8, 1, true]} />
      <meshBasicMaterial
        color={args.color}
        transparent={true}
        side={THREE.DoubleSide}
        depthWrite={false}
      />
    </mesh>
  );
}

export function Explosions() {
  const entities = useAppSelector(entitiesSelector);
  const events = useAppSelector(state => state.ui.events);
  const dispatch = useAppDispatch();

  return (
    <>
      {events?.map((event, index) => {
        let color: [number, number, number];
        let key: string;
        let removeMe: () => void;
        let position: [number, number, number];

        switch (event.kind) {
          case SHIP_IMPACT:
            // Use the current position of the target if we can find it; otherwise use the position (last known position actually) as a backup
            position =
              findShip(entities, typeof event.target === "string" ? event.target : (event.target?.name ?? ""))
                ?.position ??
              event.position ??
              [0, 0, 0];
            color = MISSILE_HIT_COLOR;
            key = "Impact-" + (event.id ?? index);
            removeMe = () => {
              if (event.id != null) {
                dispatch(removeEvent(event.id));
              }
            };
            console.log("(Explosions) key: " + key);
            return (
              <Explosion
                key={key}
                center={position}
                color={color}
                cleanupFn={removeMe}
              />
            );
          case EXHAUSTED_MISSILE:
            color = MISSILE_EXHAUSTED_COLOR;
            key = "Gone-" + (event.id ?? index);
            removeMe = () => {
              if (event.id != null) {
                dispatch(removeEvent(event.id));
              }
            };
            return (
              <Explosion
                key={key}
                center={(event.position?? [0, 0, 0])}
                color={color}
                radius={EXHAUSTED_BURST}
                cleanupFn={removeMe}
              />
            );
          case SHIP_DESTROYED:
            key = "Destroyed-" + (event.id ?? index);
            removeMe = () => {
              if (event.id != null) {
                dispatch(removeEvent(event.id));
              }
            };
            return (
              <ShipExplosion
                key={key}
                center={(event.position?? [0, 0, 0])}
                cleanupFn={removeMe}
              />
            );
          case BEAM_HIT:
            color = BEAM_HIT_COLOR;
            key = "Beam-" + (event.id ?? index);
            removeMe = () => {
              if (event.id != null) {
                dispatch(removeEvent(event.id));
              }
            };
            // The beam and an explosion where it lands. The beam is on screen
            // the longest, so it is the one that clears the event.
            return (
              <React.Fragment key={key}>
                <Beam
                  origin={(event.origin?? [0, 0, 0])}
                  end={(event.position?? [0, 0, 0])}
                  color={color}
                  cleanupFn={removeMe}
                />
                <Explosion
                  center={event.position ?? [0, 0, 0]}
                  color={color}
                  radius={BEAM_BURST}
                  cleanupFn={() => {}}
                />
              </React.Fragment>
            );
          case MESSAGE_EVENT:
            // DamageEffects don't show up as explosions so skip.
            return null;
          default:
            console.error(
              `(Effects.Effects) Unknown effect kind: ${
                event.kind
              } (${JSON.stringify(event)})`
            );
            return null;
        }
      })}
    </>
  );
}

/**
 * A result's sentence, with the ships put back into it.
 *
 * The server writes `%s` for the subject, `%t` for the ship acted on and `%c`
 * for a third party, and sends each as a name and a side. Splitting on the
 * placeholders is what lets a ship be drawn in its own colour rather than
 * being a run of text in the middle of a sentence.
 *
 * A message with no placeholders -- anything not yet converted -- prints as
 * it always did.
 */
function ResultText(args: {event: Event}) {
  const {content, ship, target, contact} = args.event;
  const named: Record<string, ShipRef | null | undefined> = {
    "%s": ship,
    "%t": typeof target === "string" ? {name: target} : target,
    "%c": contact,
  };
  const pieces = (content ?? "").split(/(%[stc])/g);
  return (
    <>
      {pieces.map((piece, index) => {
        const who = named[piece];
        return who == null ? (
          <React.Fragment key={index}>{piece}</React.Fragment>
        ) : (
          <ShipNameTag key={index} ship={who} />
        );
      })}
    </>
  );
}

/** Every ship a message names, in the order the sentence names them. */
function shipsIn(event: Event): ShipRef[] {
  const target = typeof event.target === "string" ? {name: event.target} : event.target;
  return [event.ship, target, event.contact].filter((who): who is ShipRef => who != null);
}

/**
 * The filter: which ships' results to show, and which kinds.
 *
 * Chips rather than a dropdown, because the question is "these two ships" as
 * often as "this one" -- a referee watching a boarding action, a sensop
 * watching every sensor check on one hull. Only the ships and kinds actually
 * in this round's results get a chip, so the rows stay short.
 *
 * Ships lost this round come first and say so: they are gone from everywhere
 * else on the screen, and what happened to them is what is most often looked
 * up.
 *
 * `ships` are the ships chosen that still count; see `useShipFilter`.
 */
function ResultFilter(args: {events: Event[]; ships: string[]}) {
  const dispatch = useAppDispatch();
  const ships = args.ships;
  const summary = useAppSelector((state) => state.ui.summary);
  const categories = useAppSelector((state) => state.ui.resultCategories);

  const present = useMemo(() => {
    const byName = new Map<string, ShipRef>();
    const kinds = new Set<MessageRole>();
    for (const event of args.events) {
      for (const who of shipsIn(event)) {
        if (!byName.has(who.name)) {
          byName.set(who.name, who);
        }
      }
      kinds.add(messageRole(event.category));
    }
    const lost = new Set((summary?.losses ?? []).map((loss) => loss.ship.name));
    // A chosen ship keeps her chip through a round with nothing about her, so
    // that the choice can be seen and undone.
    for (const name of ships) {
      if (!byName.has(name)) {
        byName.set(name, {name});
      }
    }
    return {
      ships: [...byName.values()].sort(
        (a, b) => Number(lost.has(b.name)) - Number(lost.has(a.name)) || a.name.localeCompare(b.name)
      ),
      lost,
      kinds: [...kinds].sort(),
    };
  }, [args.events, ships, summary]);

  const filtering = ships.length > 0 || categories.length > 0;

  if (!filtering && present.ships.length <= 1 && present.kinds.length <= 1) {
    return null;
  }

  return (
    <div className="result-filter">
      <div className="result-filter-row">
        {present.ships.map((who) => {
          const on = ships.includes(who.name);
          const lost = present.lost.has(who.name);
          const what = on ? `Showing ${who.name}` : `Show only ${who.name} and whoever else is chosen`;
          return (
            <button
              key={who.name}
              type="button"
              className={on ? "result-chip result-chip-on" : "result-chip"}
              style={{color: teamLabelColor(who.team ?? null)}}
              title={lost ? `${who.name} was lost this round. ${what}` : what}
              onClick={() => dispatch(toggleResultShip(who.name))}>
              {who.name}
              {lost && " (lost)"}
            </button>
          );
        })}
      </div>
      <div className="result-filter-row">
        {present.kinds.map((role) => {
          const on = categories.includes(role);
          return (
            <button
              key={role}
              type="button"
              className={on ? "result-chip result-chip-on" : "result-chip"}
              style={roleStyle(role)}
              title={
                on ? `Showing the ${role}'s work` : `Show only the ${role}'s work, and whatever else is chosen`
              }
              onClick={() => dispatch(toggleResultCategory(role))}>
              {role}
            </button>
          );
        })}
        {filtering && (
          <button
            type="button"
            className="result-chip result-chip-all"
            title="Show everything again"
            onClick={() => dispatch(clearResultFilters())}>
            all
          </button>
        )}
      </div>
    </div>
  );
}

/**
 * The ships chosen in the filter that still count: those named in this
 * round's results, and those in play. The choice carries over from round to
 * round, and a ship chosen in the round she was lost would otherwise hide
 * every result after it.
 */
function useShipFilter(messages: Event[]): string[] {
  const chosen = useAppSelector((state) => state.ui.resultShips);
  const entities = useAppSelector(entitiesSelector);
  return useMemo(() => {
    const named = new Set(messages.flatMap(shipsIn).map((who) => who.name));
    return chosen.filter((name) => named.has(name) || findShip(entities, name) != null);
  }, [chosen, entities, messages]);
}

/**
 * The most result lines drawn at once. A round between two big fleets has
 * thousands, and drawing them all held the page up for seconds; the filter
 * is how to find the rest.
 */
export const MAX_RESULT_LINES = 400;

/**
 * The turn's results.
 *
 * Coloured by category rather than by keyword: the server says what each line
 * is, so rewording a message never silently changes how it looks.
 */
export function ResultsWindow() {
  const events = useAppSelector(state => state.ui.events);
  const dispatch = useAppDispatch();

  const closeWindow = useCallback(() => {
    dispatch(clearMessageEvents());
    dispatch(setShowResults(false));
  }, [dispatch]);

  const messages = useMemo(() => events?.filter((event) => event.kind === MESSAGE_EVENT) ?? [], [events]);
  const shipFilter = useShipFilter(messages);
  const categoryFilter = useAppSelector((state) => state.ui.resultCategories);
  const summary = useAppSelector((state) => state.ui.summary);
  const view = useAppSelector((state) => state.ui.resultsView);
  const onShip = useCallback((name: string) => dispatch(showShipResults(name)), [dispatch]);

  // Chosen ships and chosen kinds, combining with and: "sensors, on this one
  // hull" is the case the two rows exist for. Nothing chosen means everything.
  const shown = useMemo(
    () =>
      messages.filter((event) => {
        const byShip =
          shipFilter.length === 0 || shipsIn(event).some((who) => shipFilter.includes(who.name));
        const byCategory =
          categoryFilter.length === 0 || categoryFilter.includes(messageRole(event.category));
        return byShip && byCategory;
      }),
    [messages, shipFilter, categoryFilter]
  );

  // Folded to one line, the round's results take no more room than a header:
  // how many lines, and how many checks passed and failed. Open, the whole
  // list. Folded to start with on a laptop-sized screen; the choice is
  // remembered.
  const [open, setOpen] = useState(() => {
    try {
      const saved = window.localStorage.getItem("results-open");
      if (saved != null) return saved === "1";
    } catch {
      // No storage: fall through to the default.
    }
    return window.innerWidth >= 1600;
  });
  const toggle = () =>
    setOpen((was) => {
      try {
        window.localStorage.setItem("results-open", was ? "0" : "1");
      } catch {
        // Not remembered.
      }
      return !was;
    });
  const passed = messages.filter((msg) => msg.succeeded === true).length;
  const failed = messages.filter((msg) => msg.succeeded === false).length;
  const heading = (
    <h1>
      <button type="button" className="results-toggle" aria-expanded={open} onClick={toggle}>
        {open ? "\u25BE" : "\u25B8"} Results
      </button>
      <span className="results-summary">
        {" "}
        · {messages.length} {messages.length === 1 ? "line" : "lines"}
        {passed + failed > 0 && (
          <>
            {" · "}
            <span className="result-pass">{"\u2713"}</span> {passed} <span className="result-fail">{"\u2715"}</span>{" "}
            {failed}
          </>
        )}
      </span>
    </h1>
  );

  if (!open) {
    return (
      <div id="results-window" className="computer-window results-folded" data-tutorial="results">
        {heading}
        <button className="control-input control-button blue-button results-dismiss" onClick={closeWindow}>
          Okay!
        </button>
      </div>
    );
  }

  // The round added up, or line by line: one window, since there is no room
  // for a second, and the summary first because at fleet scale a round is
  // hundreds of lines.
  const switcher = (
    <div className="results-view" role="tablist" aria-label="Results view">
      {(["summary", "details"] as const).map((which) => (
        <button
          key={which}
          type="button"
          role="tab"
          aria-selected={view === which}
          className={view === which ? "results-view-tab results-view-on" : "results-view-tab"}
          onClick={() => dispatch(setResultsView(which))}>
          {which === "summary" ? "Summary" : "Details"}
        </button>
      ))}
    </div>
  );

  return (
    <div id="results-window" className="computer-window" data-tutorial="results">
      {heading}
      {switcher}
      {view === "summary" && <RoundSummaryView summary={summary} onShip={onShip} />}
      {view === "details" && messages.length === 0 && <h2>No results</h2>}
      {view === "details" && messages.length > 0 && <ResultFilter events={messages} ships={shipFilter} />}
      {view === "details" && messages.length > 0 && shown.length === 0 && (
        <p className="sensor-empty">Nothing matches the filter.</p>
      )}
      {/* A tick or a cross against everything that was a check, so a round
          can be read at a glance. Lines that merely report something are
          indented to the same text column rather than sitting under the
          marks. */}
      {view === "details" && shown.slice(0, MAX_RESULT_LINES).map((msg, index) => (
        <p key={"msg-" + index} className="result-line" style={messageStyle(msg.category)}>
          {msg.succeeded == null ? (
            <span className="result-mark result-mark-none" aria-hidden="true" />
          ) : (
            <span
              className={msg.succeeded ? "result-mark result-pass" : "result-mark result-fail"}
              role="img"
              aria-label={msg.succeeded ? "succeeded" : "failed"}>
              {msg.succeeded ? "\u2713" : "\u2715"}
            </span>
          )}
          <span
            className={msg.roll == null ? "result-text" : "result-text result-text-rolled"}
            data-tooltip-id="result-roll"
            data-tooltip-content={msg.roll ?? undefined}
            data-tooltip-delay-show={200}>
            <ResultText event={msg} />
          </span>
        </p>
      ))}
      {view === "details" && shown.length > MAX_RESULT_LINES && (
        <p className="sensor-empty">
          {shown.length - MAX_RESULT_LINES} more lines. Choose ships or kinds above to see them.
        </p>
      )}
      {/* The arithmetic behind a line, on the line's own hover: a round is
          read for what happened, and the numbers are what you go back for. */}
      <Tooltip id="result-roll" className="console-tip console-tip-figures" />
      {/* Pinned, because the panel scrolls: a round with twenty checks in
          it should not hide the way to dismiss them. */}
      <button
        className="control-input control-button blue-button button-next-round results-dismiss"
        onClick={closeWindow}>
        Okay!
      </button>
    </div>
  )
}