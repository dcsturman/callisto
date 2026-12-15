import type * as THREE from "three";
import type { OpeningView } from "lib/entities";
import { SCALE } from "lib/universal";
import { store } from "state/store";
import { setCameraPos, setCameraQuaternion } from "state/uiSlice";

/**
 * The scene's camera, for the panels outside the canvas. The fly controls
 * move it directly, so the store's camera position is only where it was last
 * sent, not where it is now.
 */
let live: THREE.Camera | null = null;

export function setLiveCamera(camera: THREE.Camera | null) {
  live = camera;
}

/** Where the camera is and which way it faces now, in metres; null before the scene is up. */
export function currentView(): OpeningView | null {
  if (live == null) {
    return null;
  }
  const { position: p, quaternion: q } = live;
  return {
    position: [p.x / SCALE, p.y / SCALE, p.z / SCALE],
    quaternion: [q.x, q.y, q.z, q.w],
  };
}

/** Put the camera at `view`. */
export function goToView(view: OpeningView) {
  const [x, y, z] = view.position.map((metres) => metres * SCALE);
  const [qx, qy, qz, qw] = view.quaternion;
  // Directly as well as through the store: if the store already holds this
  // view, from the last time, setting it again would not move the camera.
  live?.position.set(x, y, z);
  live?.quaternion.set(qx, qy, qz, qw);
  store.dispatch(setCameraPos({ x, y, z }));
  store.dispatch(setCameraQuaternion([qx, qy, qz, qw]));
}
