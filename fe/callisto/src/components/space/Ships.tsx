import * as React from "react";
import {accelerationOf} from "lib/plan";
import { ComponentRef, memo, RefObject, useEffect, useLayoutEffect, useMemo, useRef } from "react";

import {
  Camera, Group, InstancedMesh, Intersection, Matrix4, Mesh, Object3D, PerspectiveCamera, Raycaster, SphereGeometry,
  Vector3 as Vector3Three,
} from "three";
import {
  extend,
  useThree,
  useFrame,
  Vector3,
} from "@react-three/fiber";
import type { ThreeElement, ThreeEvent } from "@react-three/fiber";
import { TextGeometry, TextGeometryParameters } from "three/addons/geometries/TextGeometry.js";

import { Line as WideLine, Text } from "@react-three/drei";
import { Line } from "lib/Util";
import { IMPACT_COLOR, nextTurnSegments } from "lib/nextTurn";

import {
  SCALE,
  TURN_IN_SECONDS,
  RANGE_BANDS,
  RANGE_BAND_NAMES
} from "lib/universal";
import { Ship as ShipType, Missile as MissileType } from "lib/entities";
import { missileCount } from "lib/missileCount";
import { isViewersOwn, undetectedTest } from "lib/contacts";
import { Box, isBox, selectableShips, shipsInBox } from "lib/boxSelect";
import { centroid } from "lib/squadrons";
import { useSquadronsShown } from "lib/useSquadrons";
import { aboardCount } from "lib/carriers";
import { missilePositions } from "lib/missileSwarm";
import { isReferee } from "lib/view";
import { ScreenBall, ScreenLabel, separateLabels } from "lib/labelLayout";
import { screenScaleFor, MISSILE_MAX_RADIUS, SHIP_LABEL_MAX_PIXELS, SHIP_MAX_RADIUS, SMALL_LABEL_MAX_PIXELS } from "lib/screenScale";
import { useLabelFont } from "lib/useLabelFont";
import { useViewer } from "lib/viewer";
import { teamBodyColor, teamLabelColor } from "lib/teams";
import { FlightPath } from "lib/flightPath";

import { addVector, scaleVector, RangeCircle } from "lib/Util";

import { useAppSelector, useAppDispatch } from "state/hooks";
import {
  setEntityToShow,
  setComputerShipName,
  setFleetSelection,
  setFocusSquadron,
  tickShips,
} from "state/uiSlice";
import {entitiesSelector} from "state/serverSlice";

extend({ TextGeometry });

// Needed for some reason to make textGeometry work.
declare module '@react-three/fiber' {
  interface ThreeElements {
    textGeometry: ThreeElement<typeof TextGeometry>;
  }
}

/**
 * Ships whose labels a squadron marker stands in for this frame, by name.
 *
 * Written by {@link SquadronMarkers} and read by each ship as the frame is
 * drawn, so a camera move hides and shows labels without re-rendering two
 * hundred components.
 */
const labelsUnderMarkers = new Set<string>();

/** How far from the camera, in scene units, a squadron becomes one marker.
 *  A ship's label is about 0.7 units tall, and past this it is a few pixels
 *  on a laptop screen. */
const MARKER_DISTANCE = 60;

/** Radius of the ball a ship is drawn as, in scene units. */
const SHIP_RADIUS = 0.2;

/** Radius of the ball a missile is drawn as, in scene units. */
const MISSILE_RADIUS = 0.1;

/** Size of a ship's name, in scene units, before it is held to a size on the screen. */
const SHIP_LABEL_SIZE = 0.7;

/** Size of the count of craft aboard, in scene units, before the same. */
const BADGE_SIZE = 0.5;

/** Size of a missile's name and a reserve ship's, in scene units, before the same. */
const SMALL_LABEL_SIZE = 0.2;

/** How far below a ship's centre her name's baseline is, in scene units, when it is not shrunk. */
const LABEL_DROP = 1.5;

/** How far below that baseline the count of craft aboard starts, in scene units, before the same. */
const BADGE_GAP = 1;

/** Colour of the line and ring that tie a name to its ship. It has to show
 *  against both the black of space and the white of the ships' balls. */
const POINTER_COLOUR = "#b04000";

type WideLineObject = ComponentRef<typeof WideLine>;

/** What one ship puts on the map, for {@link ShipSizes} to size and place. */
interface LabelledShip {
  place: RefObject<Group | null>;
  ball: RefObject<Mesh | null>;
  text: RefObject<Mesh | null>;
  badge: RefObject<Group | null>;
}

/** Every ship on the map, by name. Written by each ship as she comes and goes. */
const labelledShips = new Map<string, LabelledShip>();

/**
 * Turns a label to the camera and puts it where it reads as its owner's: under
 * the ball from afar, and beside it once the label is shrunk. Left under it, a
 * small name close up is hidden by the next ball in a tight formation.
 *
 * @param label the label, a child of its owner's group
 * @param camera the camera it faces
 * @param scale how much it is shrunk, from `screenScaleFor`
 * @param radius of the ball its owner is drawn as, in scene units, once that is shrunk
 * @param drop how far under the ball's centre it goes from afar, in scene units
 * @param besideDrop how far under the centre it goes beside the ball, in scene units before shrinking
 */
function placeLabel(
  label: Object3D, camera: Camera, scale: number, radius: number, drop: number, besideDrop: number,
) {
  label.scale.setScalar(scale);
  label.position.set(0, -(drop * scale + besideDrop * (1 - scale)) * scale, 0);
  label.lookAt(camera.position);
  label.translateX(1.5 * radius * (1 - scale));
}

/**
 * Lets the pointer hit a name anywhere in the box round it, not only on the
 * strokes of its letters. A `raycast` for the name's mesh; a hidden name is
 * never hit.
 *
 * @param raycaster the pointer's ray
 * @param hits where a hit is added
 */
function hitWholeName(this: Mesh, raycaster: Raycaster, hits: Intersection[]) {
  if (!this.visible) {
    return;
  }
  if (this.geometry.boundingBox == null) {
    this.geometry.computeBoundingBox();
  }
  const box = this.geometry.boundingBox;
  const ray = raycaster.ray.clone().applyMatrix4(this.matrixWorld.clone().invert());
  const point = box == null ? null : ray.intersectBox(box, new Vector3Three());
  if (point != null) {
    point.applyMatrix4(this.matrixWorld);
    hits.push({ distance: raycaster.ray.origin.distanceTo(point), point, object: this });
  }
}

/**
 * Draws a line between the name and the ball of the ship being pointed at, by
 * either of them or by her row in the Ships list, and a ring round the ball:
 * in a tight formation her name may be far from her, across other ships.
 *
 * @param camera the ring faces
 * @param line from ball to name
 * @param ring round the ball, of radius 1 before scaling
 * @param ship what she puts on the map, or undefined when none is pointed at
 * @returns whether there is a name and a ball to tie together
 */
function tieNameToShip(
  camera: Camera, line: WideLineObject, ring: Object3D, ship: LabelledShip | undefined,
): boolean {
  const place = ship?.place.current;
  const ball = ship?.ball.current;
  const text = ship?.text.current;
  if (place == null || ball == null || text == null || !text.visible) {
    return false;
  }
  const radius = 1.3 * SHIP_RADIUS * ball.scale.x;
  const gap = SHIP_LABEL_SIZE * text.scale.x;
  const name = new Vector3Three(-0.2 * gap, 0.5 * gap, 0).applyQuaternion(text.quaternion).add(text.position);
  const edge = name.clone().setLength(Math.min(radius, name.length()));
  line.geometry.setPositions([...edge.add(place.position), ...name.add(place.position)]);
  ring.position.copy(place.position);
  ring.scale.setScalar(radius);
  ring.lookAt(camera.position);
  return true;
}

/**
 * Sizes every ship's ball and name, and places the name, once a frame, moving names that would
 * print over each other apart. The nearer ship's name keeps its place. Names
 * seen from too far away to be shrunk are left where they are.
 */
function ShipSizes() {
  const pointedAt = useAppSelector((state) => state.ui.entityToShow);
  const pointedShip = pointedAt != null && "design" in pointedAt ? pointedAt.name : null;
  const tie = useRef<Group>(null);
  const line = useRef<WideLineObject>(null);
  const ring = useRef<Mesh>(null);

  useFrame(({ camera, size }) => {
    camera.updateMatrixWorld();
    const pixels = camera instanceof PerspectiveCamera
      ? size.height / (2 * Math.tan((camera.fov * Math.PI) / 360))
      : null;
    // The names stand upright in the scene, so with the camera rolled they
    // slope on the screen. Everything below is measured along that slope.
    const up = new Vector3Three(0, 1, 0).transformDirection(camera.matrixWorldInverse);
    const slope = Math.hypot(up.x, up.y);
    const [upX, upY] = slope > 1e-6 ? [up.x / slope, up.y / slope] : [0, 1];
    const onScreen = (at: Vector3Three): { x: number; y: number } | null => {
      const seen = at.clone().applyMatrix4(camera.matrixWorldInverse);
      if (pixels == null || seen.z >= 0) {
        return null;
      }
      const x = (seen.x / -seen.z) * pixels;
      const y = (seen.y / -seen.z) * pixels;
      return { x: x * upY - y * upX, y: x * upX + y * upY };
    };

    const balls: ScreenBall[] = [];
    const crowded: { parts: Object3D[]; label: ScreenLabel; distance: number; pixelsPerUnit: number }[] = [];
    labelledShips.forEach(({ place, ball, text, badge }, name) => {
      if (place.current == null) {
        return;
      }
      const position = place.current.position;
      const distance = camera.position.distanceTo(position);
      const scale = screenScaleFor(camera, position, size.height, SHIP_LABEL_SIZE, SHIP_LABEL_MAX_PIXELS);
      const radius = SHIP_RADIUS * screenScaleFor(camera, position, size.height, SHIP_RADIUS, SHIP_MAX_RADIUS);
      ball.current?.scale.setScalar(radius / SHIP_RADIUS);
      const visible = !labelsUnderMarkers.has(name);
      [text.current, badge.current].forEach((label, index) => {
        if (label != null) {
          const below = index * BADGE_GAP;
          label.visible = visible;
          placeLabel(label, camera, scale, radius, LABEL_DROP + below, SHIP_LABEL_SIZE / 2 + below);
        }
      });

      const centre = onScreen(position);
      if (pixels == null || centre == null) {
        return;
      }
      const pixelsPerUnit = pixels / distance;
      balls.push({ ...centre, radius: radius * pixelsPerUnit });
      if (text.current == null || !visible || scale === 1) {
        return;
      }
      const start = onScreen(text.current.position.clone().add(position));
      if (start == null) {
        return;
      }
      if (text.current.geometry.boundingBox == null) {
        text.current.geometry.computeBoundingBox();
      }
      const bounds = text.current.geometry.boundingBox;
      if (bounds == null) {
        return;
      }
      const drawn = pixelsPerUnit * scale;
      crowded.push({
        parts: badge.current == null ? [text.current] : [text.current, badge.current],
        label: {
          ...start,
          width: bounds.max.x * drawn,
          above: bounds.max.y * drawn + 1,
          below: (badge.current == null ? -bounds.min.y : BADGE_GAP + BADGE_SIZE) * drawn + 1,
        },
        distance,
        pixelsPerUnit,
      });
    });

    crowded.sort((a, b) => a.distance - b.distance);
    separateLabels(crowded.map(({ label }) => label), balls).forEach(({ dx, dy }, index) => {
      const { parts, pixelsPerUnit } = crowded[index];
      parts.forEach((part) => part.translateX(dx / pixelsPerUnit).translateY(dy / pixelsPerUnit));
    });
    if (tie.current != null && line.current != null && ring.current != null) {
      const ship = pointedShip == null ? undefined : labelledShips.get(pointedShip);
      tie.current.visible = tieNameToShip(camera, line.current, ring.current, ship);
    }
  });
  return (
    <group ref={tie} visible={false}>
      <WideLine
        ref={line}
        points={[[0, 0, 0], [0, 0, 1]]}
        color={POINTER_COLOUR}
        lineWidth={2}
        depthTest={false}
        renderOrder={1}
        frustumCulled={false}
        raycast={() => null}
      />
      <mesh ref={ring} renderOrder={1} raycast={() => null}>
        <ringGeometry args={[0.85, 1.15, 32]} />
        <meshBasicMaterial color={POINTER_COLOUR} depthTest={false} transparent={true} />
      </mesh>
    </group>
  );
}

function Ship(args: {
  ship: ShipType;
  index: number;
  undetected: boolean;
}) {
  // `showRange` holds the name of the one ship whose bands are being shown.
  // This compared it against `computerShipName` instead, which is the same
  // value in every copy of this component -- so every ship drew its own four
  // shells at once. Five ships a few thousand km apart, each with a 50,000 km
  // sphere, put twenty near-coincident surfaces in the same place, which is
  // what the display was actually showing.
  const showRange = useAppSelector(state => state.ui.showRange) === args.ship.name;
  const nextTurn = useAppSelector((state) => entitiesSelector(state).next_turn?.[args.ship.name]);
  const dispatch = useAppDispatch();

  // The ship whose console is open is the one doing the looking, or a fleet
  // commander's whole team. In the GM's all-ships view nobody is, so nothing
  // is dimmed and everything shows as it always did.
  const viewer = useViewer();
  const fleetTeam = useAppSelector((state) => state.user.fleetTeam);
  const squadron = useAppSelector((state) => state.user.squadron);

  const isOwnShip = isViewersOwn(viewer, args.ship);
  const undetected = args.undetected;
  // Two axes, deliberately kept separate: hue says which side a ship is on,
  // brightness says how well this console can see it. Scaling the team colour
  // rather than replacing it keeps both readable at once -- a dimmed red ship
  // still reads as team red, not currently detected.
  //
  // Your own ship, and every ship in the GM's all-ships view, is at full
  // brightness; a ship you merely detect is dimmed; one you cannot see is
  // dimmer still, present only because the referee's table can see the board.
  const brightness = isOwnShip || viewer == null ? 1 : undetected ? 0.06 : 0.2;
  const bodyColor = teamBodyColor(args.ship.team, brightness);
  // Detection wins over team: a ship you cannot see reads grey whatever side it
  // is on. Once detected the team colour comes through, dimmed for anything
  // that is not the ship whose console is open.
  const labelColor = teamLabelColor(args.ship.team, {
    undetected,
    dim: !(isOwnShip || viewer == null),
  });

  const placeRef = useRef<Group>(null);
  const textRef = useRef<Mesh>(null);
  const badgeRef = useRef<Group>(null);
  const shipRef = useRef<Mesh>(null);
  const textGeoRef = useRef<TextGeometry>(null);
  const shipGeoRef = useRef<SphereGeometry>(null);

  const shipName = args.ship.name;
  // Before the next frame is drawn, so that she never shows a name not yet placed.
  useLayoutEffect(() => {
    labelledShips.set(shipName, { place: placeRef, ball: shipRef, text: textRef, badge: badgeRef });
    return () => {
      labelledShips.delete(shipName);
    };
  }, [shipName]);

  // A carrier wears how many craft she has aboard: they are not on the
  // plot, and the count is the only sign of them from here. Shown to those
  // who can see her at all; an undetected ship gives nothing away.
  const aboard = undetected ? 0 : aboardCount(args.ship);

  // The label's geometry is rebuilt whenever its arguments change, and an
  // options object made afresh on each render counts as a change: every
  // render of every ship re-extruded its name. Two hundred of them on each
  // world update, and on each frame of a camera move, for nothing.
  // Who is crewing her is something only a contact tells you.
  const labelText =
    args.ship.controller === "AI" && !undetected ? `${args.ship.name} [AI]` : args.ship.name;
  const labelFont = useLabelFont();
  const labelArgs = useMemo(
    (): [string, TextGeometryParameters] | null =>
      labelFont == null ? null : [labelText, { font: labelFont, size: SHIP_LABEL_SIZE, depth: 0.05 }],
    [labelText, labelFont],
  );
  // Everything under the pointer is told of it, nearest first, so without this
  // the farthest ship would win. Stopped before showing, not after: stopping
  // tells what is behind that the pointer has left, and that shows nothing.
  function handlePointerOver(event: ThreeEvent<PointerEvent>) {
    event.stopPropagation();
    dispatch(setEntityToShow(args.ship));
  }
  function handleShipClick(event: ThreeEvent<MouseEvent>) {
    // A fleet commander takes the helm of their own team's ships only, a
    // squadron commander of their squadron's.
    if (fleetTeam != null && args.ship.team !== fleetTeam) {
      return;
    }
    if (squadron != null && !(args.ship.team === squadron.team && args.ship.squadron === squadron.name)) {
      return;
    }
    event.stopPropagation();
    dispatch(setComputerShipName(args.ship.name));
  }

  return (
    <>
      {showRange &&
        RANGE_BANDS.map((distance, index) => (
          <RangeCircle
            pos={scaleVector(args.ship.position, SCALE)}
            distance={distance}
            // Named, so a band is identified by its label rather than by
            // counting rings outwards or reading a shade.
            label={RANGE_BAND_NAMES[index]}
            key={args.ship.name + "range" + index}
            color={"#5ba0ff"}
          />
        ))}
      <group ref={placeRef} position={scaleVector(args.ship.position, SCALE) as Vector3}>
        <mesh
          ref={shipRef}
          position={[0, 0, 0]}
          onPointerOver={handlePointerOver}
          onPointerLeave={() => dispatch(setEntityToShow(null))}
          onClick={handleShipClick}>
          <sphereGeometry ref={shipGeoRef} args={[SHIP_RADIUS]} />
          {/* HDR: the composer keeps a half-float buffer, so values above 1
              survive and set how hard a ship blooms relative to dimmer things
              like the labels. */}
          <meshBasicMaterial color={bodyColor} />
        </mesh>
        {/* Course and planned burn are what sensors tell you: an undetected
            ship shows neither. */}
        {!undetected && (
          <>
            {/* Next turn as the server will fly it: coasting, her burn, and
                the planets' pull her drive cannot cancel. */}
            {nextTurn != null &&
              nextTurnSegments(nextTurn).map((segment, index) => (
                <Line
                  key={index}
                  start={scaleVector(segment.start, SCALE)}
                  end={scaleVector(segment.end, SCALE)}
                  color={segment.color}
                />
              ))}
            {/* From a server that does not send next turn, the course as it
                was always drawn. */}
            {nextTurn == null && (
              <>
              {/* vector showing a ships's velocity (so distance next turn) */}
              <Line
                start={[0, 0, 0]}
                end={scaleVector(args.ship.velocity, SCALE * TURN_IN_SECONDS)}
                color="red"
              />
              {/* vector showing a ships's planed move in the next turn */}
              <Line
                start={scaleVector(args.ship.velocity, SCALE * TURN_IN_SECONDS)}
                end={addVector(
                  scaleVector(
                    accelerationOf(args.ship.plan[0]),
                    SCALE * TURN_IN_SECONDS * TURN_IN_SECONDS
                  ),
                  scaleVector(args.ship.velocity, SCALE * TURN_IN_SECONDS)
                )}
                color="green"
              />
              </>
            )}
          </>
        )}
        {/* An AI-crewed ship says so where everyone looks: on the map. */}
        {labelArgs != null && (
          <mesh
            ref={textRef}
            raycast={hitWholeName}
            onPointerOver={handlePointerOver}
            onPointerLeave={() => dispatch(setEntityToShow(null))}>
            <textGeometry ref={textGeoRef} args={labelArgs} />
            <meshBasicMaterial attach="material" color={labelColor} />
          </mesh>
        )}
        {aboard > 0 && (
          <group ref={badgeRef}>
            <Text color={labelColor} fontSize={BADGE_SIZE} anchorY="top" anchorX="left">
              {`${aboard} aboard`}
            </Text>
          </group>
        )}
      </group>
    </>
  );
}

/**
 * Every ship, plus the squadron markers and box-select.
 *
 * Memoised: the scene's parent re-renders on every frame of a camera move,
 * since it holds the camera's position, and without this every ship re-drew
 * with it.
 */
export const Ships = memo(function Ships() {
  const entities = useAppSelector(entitiesSelector);
  const viewer = useViewer();
  // Worked out once for the whole fleet: asked ship by ship it read every
  // team-mate's contacts for every ship, which is a million look-ups at a
  // hundred a side.
  const undetected = useMemo(() => undetectedTest(viewer, entities.ships), [viewer, entities.ships]);

  return (
    <>
      {entities.ships.map((ship, index) => (
        <Ship
          key={ship.name}
          ship={ship}
          index={index}
          undetected={undetected(ship)}
        />
      ))}
      {(entities.reserves ?? []).map((ship) => (
        <ReserveMarker key={`reserve-${ship.name}`} ship={ship} />
      ))}
      <SquadronMarkers />
      <ShipSizes />
      <BoxSelect />
    </>
  );
});

/**
 * Where a ship held in reserve will appear when released: a faint wire
 * outline and her name, on the referee's screen only -- nobody else is sent
 * her. Not selectable; she is not in play.
 */
function ReserveMarker(args: { ship: ShipType }) {
  const { camera } = useThree();
  const place = useRef<Group>(null);
  const label = useRef<Group>(null);
  const text = useRef<Object3D>(null);
  const colour = teamLabelColor(args.ship.team);
  useFrame(({ size }) => {
    label.current?.lookAt(camera.position);
    if (place.current != null) {
      text.current?.scale.setScalar(
        screenScaleFor(camera, place.current.position, size.height, SMALL_LABEL_SIZE, SMALL_LABEL_MAX_PIXELS),
      );
    }
  });
  return (
    <group ref={place} position={scaleVector(args.ship.position, SCALE) as Vector3}>
      <mesh>
        <octahedronGeometry args={[0.3]} />
        <meshBasicMaterial color={colour} wireframe={true} transparent={true} opacity={0.45} />
      </mesh>
      <group ref={label}>
        <Text
          ref={text}
          color={colour}
          fillOpacity={0.6}
          fontSize={SMALL_LABEL_SIZE}
          position={[0, -0.4, 0]}
          anchorY="top">
          {`${args.ship.name} (reserve)`}
        </Text>
      </group>
    </group>
  );
}

/** A squadron as its marker draws it. */
interface MarkerSquadron {
  key: string;
  team: string | null;
  name: string;
  ships: string[];
  centre: [number, number, number];
}

/**
 * One labelled marker per squadron when the camera is far from it, in place
 * of a label per ship: a hundred labels at that distance are a smear. Only
 * the squadrons the viewer is entitled to know of: every one for the
 * referee, their own side's for anyone else. Clicking a marker selects the
 * squadron, as the roster's Select does.
 */
function SquadronMarkers() {
  const entities = useAppSelector(entitiesSelector);
  const markers = useAppSelector((state) => state.ui.squadronMarkers);
  const enabled = useSquadronsShown() && markers;
  const viewer = useViewer();
  const roles = useAppSelector((state) => state.user.roles);
  const shipName = useAppSelector((state) => state.user.shipName);
  const fleetTeam = useAppSelector((state) => state.user.fleetTeam);
  const dispatch = useAppDispatch();
  const canSelect = fleetTeam != null || isReferee(roles, shipName);

  const squadrons: MarkerSquadron[] = useMemo(() => {
    const team = viewer == null ? undefined : "ship" in viewer ? viewer.ship.team ?? null : viewer.team;
    const groups = new Map<string, ShipType[]>();
    entities.ships
      .filter((ship) => ship.squadron != null && (team === undefined || (ship.team ?? null) === team))
      .forEach((ship) => {
        const key = `${ship.team ?? ""}\u0000${ship.squadron}`;
        groups.set(key, [...(groups.get(key) ?? []), ship]);
      });
    return [...groups.entries()].map(([key, ships]) => ({
      key,
      team: ships[0].team ?? null,
      name: ships[0].squadron as string,
      ships: ships.map((ship) => ship.name),
      centre: scaleVector(centroid(ships), SCALE) as [number, number, number],
    }));
  }, [entities.ships, viewer]);

  if (!enabled) {
    return null;
  }
  return (
    <>
      {squadrons.map((squadron) => (
        <SquadronMarker
          key={squadron.key}
          squadron={squadron}
          onSelect={
            canSelect
              ? () => {
                  dispatch(setFleetSelection(squadron.ships));
                  dispatch(setFocusSquadron({ team: squadron.team, name: squadron.name }));
                }
              : undefined
          }
        />
      ))}
    </>
  );
}

function SquadronMarker(args: { squadron: MarkerSquadron; onSelect?: () => void }) {
  const { camera } = useThree();
  const group = useRef<Group>(null);
  const label = useRef<Group>(null);
  const { squadron } = args;
  const colour = teamLabelColor(squadron.team as ShipType["team"]);

  // A marker switched off, or a squadron gone or changed, gives its ships
  // their labels back.
  const members = squadron.ships.join("\u0000");
  useEffect(() => () => members.split("\u0000").forEach((name) => labelsUnderMarkers.delete(name)), [members]);

  useFrame(() => {
    if (group.current == null) {
      return;
    }
    const distance = camera.position.distanceTo(group.current.position);
    const far = distance > MARKER_DISTANCE;
    group.current.visible = far;
    squadron.ships.forEach((name) => (far ? labelsUnderMarkers.add(name) : labelsUnderMarkers.delete(name)));
    if (far) {
      // The same size on the screen however far away it is.
      group.current.scale.setScalar(distance / MARKER_DISTANCE);
      label.current?.lookAt(camera.position);
    }
  });

  return (
    <group ref={group} position={squadron.centre as Vector3} visible={false}>
      <mesh
        onClick={(event) => {
          if (args.onSelect != null && group.current?.visible) {
            event.stopPropagation();
            args.onSelect();
          }
        }}>
        <octahedronGeometry args={[0.8]} />
        <meshBasicMaterial color={colour} wireframe={true} />
      </mesh>
      <group ref={label}>
        <Text color={colour} fontSize={1.2} position={[0, -2, 0]} anchorY="top">
          {`${squadron.name} (${squadron.ships.length})`}
        </Text>
      </group>
    </group>
  );
}

/**
 * Shift-drag in the view to tick every ship inside the box for the
 * Squadrons panel's Move; Shift-Ctrl (or Shift-⌘) drag adds to the ticks.
 * For the referee and a fleet commander, who are the ones making squadrons;
 * a fleet commander ticks only their own side. Listens before the camera
 * controls do, so a box drag does not also swing the view.
 */
function BoxSelect() {
  const { camera, size } = useThree();
  const entities = useAppSelector(entitiesSelector);
  const roles = useAppSelector((state) => state.user.roles);
  const shipName = useAppSelector((state) => state.user.shipName);
  const fleetTeam = useAppSelector((state) => state.user.fleetTeam);
  const dispatch = useAppDispatch();
  const referee = isReferee(roles, shipName);
  const allowed = referee || fleetTeam != null;

  // The latest of everything the listeners read, so they need not be
  // re-attached on every world update.
  const latest = useRef({ ships: entities.ships, referee, fleetTeam, camera, size });
  latest.current = { ships: entities.ships, referee, fleetTeam, camera, size };

  useEffect(() => {
    const container = document.getElementById("main-canvas");
    if (!allowed || container == null) {
      return undefined;
    }
    let start: { x: number; y: number; add: boolean } | null = null;
    const rect = document.createElement("div");
    rect.className = "box-select";
    rect.style.display = "none";
    document.body.appendChild(rect);

    const draw = (box: Box) => {
      rect.style.display = "block";
      rect.style.left = `${Math.min(box.x0, box.x1)}px`;
      rect.style.top = `${Math.min(box.y0, box.y1)}px`;
      rect.style.width = `${Math.abs(box.x1 - box.x0)}px`;
      rect.style.height = `${Math.abs(box.y1 - box.y0)}px`;
    };
    const move = (event: PointerEvent) => {
      if (start != null) {
        draw({ x0: start.x, y0: start.y, x1: event.clientX, y1: event.clientY });
      }
    };
    const up = (event: PointerEvent) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      rect.style.display = "none";
      if (start == null) {
        return;
      }
      const box = { x0: start.x, y0: start.y, x1: event.clientX, y1: event.clientY };
      const add = start.add;
      start = null;
      if (!isBox(box)) {
        return;
      }
      const { ships, referee, fleetTeam, camera, size } = latest.current;
      const bounds = container.getBoundingClientRect();
      const toScreen = (position: [number, number, number]): [number, number] | null => {
        const at = new Vector3Three(position[0] * SCALE, position[1] * SCALE, position[2] * SCALE).project(camera);
        if (at.z > 1) {
          return null;
        }
        return [bounds.left + ((at.x + 1) / 2) * size.width, bounds.top + ((1 - at.y) / 2) * size.height];
      };
      const inBox = new Set(shipsInBox(selectableShips(ships, referee, fleetTeam), toScreen, box));
      const boxed = ships.filter((ship) => inBox.has(ship.name));
      // Squadrons are made within a team, so a referee's box keeps the team
      // it caught most of.
      const counts = new Map<string | null, number>();
      boxed.forEach((ship) => counts.set(ship.team ?? null, (counts.get(ship.team ?? null) ?? 0) + 1));
      const team = [...counts.entries()].sort((a, b) => b[1] - a[1])[0]?.[0];
      const names = boxed.filter((ship) => (ship.team ?? null) === team).map((ship) => ship.name);
      dispatch(add ? tickShips({ ships: names, on: true }) : setFleetSelection(names));
    };
    const down = (event: PointerEvent) => {
      if (!event.shiftKey || event.button !== 0) {
        return;
      }
      // Ours, not the camera's: it would turn the view as the box is drawn.
      event.stopPropagation();
      event.preventDefault();
      start = { x: event.clientX, y: event.clientY, add: event.ctrlKey || event.metaKey };
      window.addEventListener("pointermove", move);
      window.addEventListener("pointerup", up);
    };
    container.addEventListener("pointerdown", down, { capture: true });
    return () => {
      container.removeEventListener("pointerdown", down, { capture: true });
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      rect.remove();
    };
  }, [allowed, dispatch]);

  return null;
}

export function Missile(args: { missile: MissileType; index: number }) {
  const labelRef = useRef<Group>(null);
  const ballRef = useRef<Mesh>(null);
  const textRef = useRef<Object3D>(null);
  const dispatch = useAppDispatch();

  useFrame(({ camera, size }) => {
    if (labelRef.current != null && textRef.current != null) {
      const position = labelRef.current.position;
      const scale = screenScaleFor(camera, position, size.height, SMALL_LABEL_SIZE, SMALL_LABEL_MAX_PIXELS);
      const ballScale = screenScaleFor(camera, position, size.height, MISSILE_RADIUS, MISSILE_MAX_RADIUS);
      ballRef.current?.scale.setScalar(ballScale);
      placeLabel(textRef.current, camera, scale, MISSILE_RADIUS * ballScale, MISSILE_RADIUS, 0);
    }
  });

  return (
    <>
      <group
        ref={labelRef}
        position={scaleVector(args.missile.position, SCALE) as Vector3}>
        <mesh
          ref={ballRef}
          position={[0, 0, 0]}
          onPointerOver={(event) => {
            // As for a ship: the nearest wins, and stopping comes first.
            event.stopPropagation();
            dispatch(setEntityToShow(args.missile));
          }}
          onPointerLeave={() => dispatch(setEntityToShow(null))}>
          <sphereGeometry args={[MISSILE_RADIUS]} />
          <meshBasicMaterial color={[8.0, 0, 0]} />
        </mesh>
        {/* vector showing a missile's velocity (so distance next turn) */}
        <Line
          start={[0, 0, 0]}
          end={scaleVector(args.missile.velocity, SCALE * TURN_IN_SECONDS)}
          color="grey"
        />
        {/* vector showing a missile's planed move in the next turn */}
        <Line
          start={scaleVector(args.missile.velocity, SCALE * TURN_IN_SECONDS)}
          end={addVector(
            scaleVector(
              args.missile.acceleration,
              SCALE * TURN_IN_SECONDS * TURN_IN_SECONDS
            ),
            scaleVector(args.missile.velocity, SCALE * TURN_IN_SECONDS)
          )}
          color="green"
        />
        <Text ref={textRef} color="grey" fontSize={SMALL_LABEL_SIZE} anchorX="left">
          {missileCount(args.missile) > 1
            ? `${args.missile.name} ×${missileCount(args.missile)}`
            : args.missile.name}
        </Text>
      </group>
    </>
  );
}

/**
 * Above this many missiles in flight they are drawn as one swarm, without
 * names or vectors. Each missile drawn on its own is a sphere, two lines and
 * a text label: thousands of them is thousands of draw calls and text
 * meshes, which no laptop draws at a usable rate.
 */
export const MISSILE_DETAIL_LIMIT = 300;

/** Memoised for the reason {@link Ships} is. */
export const Missiles = memo(function Missiles() {
  const entities = useAppSelector(entitiesSelector);

  if (entities.missiles.length > MISSILE_DETAIL_LIMIT) {
    return <MissileSwarm key={entities.missiles.length} missiles={entities.missiles} />;
  }
  return (
    <>
      {entities.missiles.map((missile, index) => (
        <Missile key={missile.name} missile={missile} index={index} />
      ))}
    </>
  );
});

/** A swarm of missiles as one instanced mesh: one draw call however many.
 *  Keyed on the count by its caller, since an instanced mesh's size is fixed
 *  when it is made. */
function MissileSwarm(args: { missiles: MissileType[] }) {
  const mesh = useRef<InstancedMesh>(null);
  useLayoutEffect(() => {
    const swarm = mesh.current;
    if (swarm == null) {
      return;
    }
    const at = missilePositions(args.missiles);
    const place = new Matrix4();
    for (let i = 0; i < args.missiles.length; i++) {
      place.makeTranslation(at[i * 3], at[i * 3 + 1], at[i * 3 + 2]);
      swarm.setMatrixAt(i, place);
    }
    swarm.instanceMatrix.needsUpdate = true;
    swarm.computeBoundingSphere();
  }, [args.missiles]);

  return (
    <instancedMesh ref={mesh} args={[undefined, undefined, args.missiles.length]} frustumCulled={false}>
      <sphereGeometry args={[0.1, 6, 4]} />
      <meshBasicMaterial color={[8.0, 0, 0]} />
    </instancedMesh>
  );
}

export function Route(args: { plan: FlightPath }) {
  const start = scaleVector(args.plan.path[0], -1.0 * SCALE);
  let prev = args.plan.path[0];
  const path = args.plan.path.slice(1);

  return (
    <group position={scaleVector(prev, SCALE) as Vector3}>
      {path.map((point, index) => {
        const oldPoint = prev;
        prev = point;
        return (
          <Line
            key={index}
            start={addVector(start, scaleVector(oldPoint, SCALE))}
            end={addVector(start, scaleVector(point, SCALE))}
            color={args.plan.gravity?.impact != null && index === path.length - 1 ? IMPACT_COLOR : "orange"}
          />
        );
      })}
    </group>
  );
}
