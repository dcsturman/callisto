import { PerspectiveCamera } from "three";
import type { Camera, Vector3 } from "three";

/** The tallest a ship's name is drawn, in CSS pixels per em of its font. */
export const SHIP_LABEL_MAX_PIXELS = 14;

/** The tallest the smaller notes are drawn: missile names, craft aboard, reserves. */
export const SMALL_LABEL_MAX_PIXELS = 11;

/**
 * How much to shrink a label so that zooming in stops enlarging it.
 *
 * Text in the scene is sized in world units, so it grows without limit as the
 * camera closes in, and the names of ships near each other pile up. Held at a
 * size on the screen instead, the names draw apart as the ships do.
 *
 * @param fontSize the label's size in scene units
 * @param distance from the camera to the label, in scene units
 * @param fov the camera's vertical field of view, in degrees
 * @param viewHeight the height of the view, in CSS pixels
 * @param maxPixels the largest the label may be on the screen, in CSS pixels
 * @returns the scale to draw it at, 1 when it is already small enough
 */
export function labelScale(
  fontSize: number,
  distance: number,
  fov: number,
  viewHeight: number,
  maxPixels: number,
): number {
  const unitsInView = 2 * distance * Math.tan((fov * Math.PI) / 360);
  const pixels = (fontSize * viewHeight) / unitsInView;
  return pixels > maxPixels ? maxPixels / pixels : 1;
}

/** {@link labelScale} for a label at `position` in the scene, as `camera` sees it. */
export function labelScaleFor(
  camera: Camera,
  position: Vector3,
  viewHeight: number,
  fontSize: number,
  maxPixels: number,
): number {
  return camera instanceof PerspectiveCamera
    ? labelScale(fontSize, camera.position.distanceTo(position), camera.fov, viewHeight, maxPixels)
    : 1;
}
