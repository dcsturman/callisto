import * as React from "react";
import { useLayoutEffect, useMemo, useRef } from "react";
import * as THREE from "three";
import { useFrame } from "@react-three/fiber";
import { Text } from "@react-three/drei";

import { isViewersOwn } from "lib/contacts";
import { Ship } from "lib/entities";
import { crossingPoint, escapingShip, formatDistance, isNearby, JumpLimit, jumpLimits, limitRadius } from "lib/jumpLimits";
import { SCALE } from "lib/universal";
import { LABEL_SCALE, Line, RangeCircle, RangeSphere, scaleVector } from "lib/Util";
import { useRangeOrigin, useViewer } from "lib/viewer";

import { useAppSelector } from "state/hooks";
import { entitiesSelector } from "state/serverSlice";

const LIMIT_COLOUR = "#9ab0c4";

/** The one limit that decides whether the ship can jump, in the colours the Jump board uses. */
const INSIDE_COLOUR = "#ffb84d";
const CLEAR_COLOUR = "#63c08c";

/** A ring smaller than this on the screen, as a radius in pixels, goes unnamed: names of
 *  limits too small to see cover the map and point at nothing. */
const SMALLEST_NAMED_RING = 12;

/** Points along the arc of a limit, either side of where the ship crosses it. */
const ARC_POINTS = 256;

/** Radius of the mark where the ship crosses the limit, as a part of its distance from the camera. */
const MARK_SCALE = 0.008;

const ORIGIN: [number, number, number] = [0, 0, 0];

/** Reused so that turning the arc each frame allocates nothing. */
const EYE = new THREE.Vector3();
const OUT = new THREE.Vector3();
const ALONG = new THREE.Vector3();
const BASIS = new THREE.Matrix4();

/**
 * The 100-diameter limits on the map.
 *
 * With a ship to show them for, only the limits near her, and the one she has
 * to clear marked with how far she has to go. With none, every limit.
 */
export function JumpLimits() {
  const { ships, planets } = useAppSelector(entitiesSelector);
  const viewer = useViewer();
  const open = useRangeOrigin();
  const ship = useMemo(
    () => open ?? escapingShip(viewer == null ? ships : ships.filter((ship) => isViewersOwn(viewer, ship)), planets),
    [open, viewer, ships, planets],
  );
  const limits = useMemo(() => (ship == null ? [] : jumpLimits(ship.position, planets)), [ship, planets]);
  const deciding = limits.length === 0 ? null : limits[0];
  const shown =
    deciding == null
      ? planets
      : limits.filter((limit) => limit === deciding || isNearby(limit)).map((limit) => limit.planet);

  return (
    <>
      {/* Each limit is drawn twice, because neither shape works from both
          sides of it. A silhouette circle reads from outside but hides itself
          once the camera is within the sphere -- which it is for any fight
          near the planet. A shell drawn on its inside faces reads from within
          but is nearly nothing from far away, where it is a small faint ball.
          Together they cover both, and only one of them is ever doing the
          work. */}
      {shown.map((planet) => (
        <React.Fragment key={planet.name}>
          <RangeCircle
            pos={scaleVector(planet.position, SCALE)}
            distance={limitRadius(planet)}
            label={planet === deciding?.planet ? undefined : `${planet.name} 100 diameter limit`}
            smallestNamed={SMALLEST_NAMED_RING}
            color={LIMIT_COLOUR}
            opacity={0.7}
          />
          <RangeSphere
            pos={scaleVector(planet.position, SCALE)}
            distance={limitRadius(planet)}
            order={12}
            color={LIMIT_COLOUR}
            opacity={0.1}
          />
        </React.Fragment>
      ))}
      {ship != null && deciding != null && <WayOut ship={ship} limit={deciding} />}
    </>
  );
}

/**
 * Where a ship crosses the limit she has to clear, and how far that is.
 *
 * A star's limit can be thousands of millions of kilometres across, so the
 * camera is nearly always inside it, where a sphere has no outline to draw.
 * There an arc of the limit is drawn instead, through the point where she
 * crosses it, and the star, too small to know by sight, is named.
 */
function WayOut({ ship, limit }: { ship: Ship; limit: JumpLimit }) {
  const mark = useRef<THREE.Group>(null);
  const arc = useRef<THREE.Group>(null);
  const line = useRef<THREE.Line>(null);
  const body = useRef<THREE.Group>(null);
  const colour = limit.toGo >= 0 ? INSIDE_COLOUR : CLEAR_COLOUR;
  const radius = limit.radius * SCALE;
  const centre = useMemo(() => new THREE.Vector3(...scaleVector(limit.planet.position, SCALE)), [limit]);
  const { crossing, toShip } = useMemo(() => {
    const point = crossingPoint(ship.position, limit);
    return {
      crossing: new THREE.Vector3(...scaleVector(point, SCALE)),
      toShip: scaleVector(ship.position.map((x, i) => x - point[i]) as [number, number, number], SCALE),
    };
  }, [ship, limit]);

  // Measured from the crossing, and closest together there, so that the arc
  // is exact beside the ship however large the limit is.
  useLayoutEffect(() => {
    const points = [];
    for (let i = -ARC_POINTS; i <= ARC_POINTS; i++) {
      const angle = Math.PI * (i / ARC_POINTS) ** 3;
      points.push(new THREE.Vector3(-2 * radius * Math.sin(angle / 2) ** 2, radius * Math.sin(angle), 0));
    }
    line.current?.geometry.setFromPoints(points);
  }, [radius]);

  useFrame(({ camera }) => {
    if (mark.current == null || arc.current == null || body.current == null) {
      return;
    }
    mark.current.scale.setScalar(camera.position.distanceTo(crossing));
    mark.current.quaternion.copy(camera.quaternion);

    const eye = EYE.copy(camera.position).sub(centre);
    const inside = eye.length() <= radius;
    arc.current.visible = inside;
    body.current.visible = inside;
    if (!inside) {
      return;
    }
    body.current.scale.setScalar(eye.length());
    body.current.quaternion.copy(camera.quaternion);

    // Turned about the line from the body to the crossing until it faces the
    // camera as squarely as it can.
    const out = OUT.copy(crossing).sub(centre).normalize();
    const facing = eye.addScaledVector(out, -eye.dot(out));
    if (facing.lengthSq() < 1e-12 * radius * radius) {
      facing.crossVectors(out, camera.up);
    }
    facing.normalize();
    const along = ALONG.crossVectors(facing, out);
    arc.current.quaternion.setFromRotationMatrix(BASIS.makeBasis(out, along, facing));
  });

  return (
    <>
      {/* Measured from the crossing too: a star's distance from the origin
          leaves the graphics card too few digits to put it on her course. */}
      <group position={crossing}>
        <Line start={toShip} end={ORIGIN} color={colour} under={true} />
      </group>
      <group ref={arc} position={crossing}>
        <line_ ref={line} frustumCulled={false}>
          <bufferGeometry />
          <lineBasicMaterial color={LIMIT_COLOUR} transparent={true} opacity={0.7} depthWrite={false} />
        </line_>
      </group>
      <group ref={mark} position={crossing}>
        <mesh>
          <ringGeometry args={[0.75 * MARK_SCALE, MARK_SCALE, 32]} />
          <meshBasicMaterial color={colour} depthTest={false} transparent={true} />
        </mesh>
        <Text
          position={[0, 1.6 * MARK_SCALE, 0]}
          fontSize={LABEL_SCALE}
          color={colour}
          textAlign="center"
          anchorX="center"
          anchorY="bottom">
          {`${limit.planet.name} 100 diameter limit\n${ship.name}: ${
            limit.toGo >= 0 ? `${formatDistance(limit.toGo)} to go` : `${formatDistance(-limit.toGo)} clear`
          }`}
        </Text>
      </group>
      <group ref={body} position={centre}>
        <Text position={[0, -1.6 * MARK_SCALE, 0]} fontSize={LABEL_SCALE} color={LIMIT_COLOUR} anchorX="center" anchorY="top">
          {limit.planet.name}
        </Text>
      </group>
    </>
  );
}
