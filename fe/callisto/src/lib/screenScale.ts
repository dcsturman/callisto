import { PerspectiveCamera } from "three";
import type { Camera, Vector3 } from "three";

/** The tallest a ship's name is drawn, in CSS pixels per em of its font. */
export const SHIP_LABEL_MAX_PIXELS = 14;

/** The tallest the smaller notes are drawn: missile names and reserves. */
export const SMALL_LABEL_MAX_PIXELS = 11;

/** The largest the balls ships and missiles are drawn as get, as a radius in CSS pixels. */
export const SHIP_MAX_RADIUS = 10;
export const MISSILE_MAX_RADIUS = 6;

/**
 * How much to shrink a label or a ball so that zooming in stops enlarging it.
 *
 * Both are sized in world units, so they grow without limit as the camera
 * closes in, and those of ships near each other run together. Held at a size
 * on the screen instead, they draw apart as the ships do.
 *
 * @param length the font size or radius, in scene units
 * @param distance from the camera to it, in scene units
 * @param fov the camera's vertical field of view, in degrees
 * @param viewHeight the height of the view, in CSS pixels
 * @param maxPixels the largest that length may be on the screen, in CSS pixels
 * @returns the scale to draw it at, 1 when it is already small enough
 */
export function screenScale(
  length: number,
  distance: number,
  fov: number,
  viewHeight: number,
  maxPixels: number,
): number {
  const unitsInView = 2 * distance * Math.tan((fov * Math.PI) / 360);
  const pixels = (length * viewHeight) / unitsInView;
  return pixels > maxPixels ? maxPixels / pixels : 1;
}

/** {@link screenScale} for something at `position` in the scene, as `camera` sees it. */
export function screenScaleFor(
  camera: Camera,
  position: Vector3,
  viewHeight: number,
  length: number,
  maxPixels: number,
): number {
  return camera instanceof PerspectiveCamera
    ? screenScale(length, camera.position.distanceTo(position), camera.fov, viewHeight, maxPixels)
    : 1;
}
