import * as React from "react";
import { useFrame, useLoader } from "@react-three/fiber";
import * as THREE from "three";

import { TextureLoader } from "three";

import { Line, RangeCircle, scaleVector } from "lib/Util";
import { SCALE } from "lib/universal";
import { POST_COLOUR, postsToDraw } from "lib/posts";
import { Planet as PlanetType } from "lib/entities";

import { useAppSelector } from "state/hooks";
import { entitiesSelector } from "state/serverSlice";

import { JumpLimits } from "./JumpLimits";
import { Planet } from "./Planet";

function Planets(args: { planets: PlanetType[] }) {
  const gravityWell = useAppSelector((state) => state.ui.gravityWells);

  return (
    <>
      {args.planets.map((planet) => (
        <Planet
          key={planet.name}
          planet={planet}
          controlGravityWell={gravityWell}
        />
      ))}
    </>
  );
}

function Galaxy() {
  const starColorMap = useLoader(TextureLoader, "/assets/galaxy1.png");
  // The sky goes wherever the camera does. Pinned at the origin, it was left
  // behind by any ship more than its radius out (500 million km), and the
  // stars vanished.
  const sky = React.useRef<THREE.Mesh>(null);
  useFrame(({ camera }) => sky.current?.position.copy(camera.position));

  return (
    <>
      {/* Drawn first and left out of the depth buffer. At these distances
          depth can't tell the sky from what is behind or before it, and it
          cut blocky holes in the 100-diameter limits and the stars' discs.
          Only an opaque material is drawn first, so the picture's own
          transparency is asked for by its blending instead. */}
      <mesh ref={sky} renderOrder={-2}>
        <sphereGeometry args={[500000, 64, 64]} />
        <meshBasicMaterial
          map={starColorMap}
          side={THREE.BackSide}
          depthTest={false}
          depthWrite={false}
          blending={THREE.CustomBlending}
          blendSrc={THREE.SrcAlphaFactor}
          blendDst={THREE.OneMinusSrcAlphaFactor}
          blendSrcAlpha={THREE.OneFactor}
        />
      </mesh>
    </>
  );
}

function Axes() {
  return (
    <>
      <Line start={[-400000, 0, 0]} end={[400000, 0, 0]} color="blue" />
      <Line start={[0, -400000, 0]} end={[0, 400000, 0]} color="green" />
      <Line start={[0, 0, -400000]} end={[0, 0, 400000]} />
    </>
  );
}

function SpaceView() {
  const entities = useAppSelector(entitiesSelector);
  const planets = entities.planets;
  const jumpDistance = useAppSelector((state) => state.ui.jumpDistance);

  return (
    <>
      <Axes />
      <Planets planets={planets} />
      {jumpDistance && <JumpLimits />}
      {/* Where each Hold side is meant to be: a ring of the radius that
          counts as holding, in purple so it is never read as a range ring
          or a team. */}
      {postsToDraw(entities).map((post) => (
        <RangeCircle
          key={post.key}
          pos={scaleVector(post.position, SCALE)}
          distance={post.radius}
          label={post.label}
          color={POST_COLOUR}
          opacity={0.8}
        />
      ))}
      <Galaxy />
    </>
  );
}

export default SpaceView;
