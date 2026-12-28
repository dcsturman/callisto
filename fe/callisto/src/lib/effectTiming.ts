/** How an effect looks at one moment: its scale, and its opacity from 0 to 1. */
export interface Look {
  scale: number;
  opacity: number;
}

/** A look to reach, and the milliseconds taken to reach it from the one before. */
export interface Step extends Look {
  ms: number;
}

/**
 * The look of an effect that moves at a steady rate through `steps`.
 *
 * Before zero it holds `from`, and past the end it holds the last step.
 *
 * @param elapsed milliseconds since the effect began to move
 */
export function lookAlong(from: Look, steps: Step[], elapsed: number): Look {
  let last = from;
  let left = Math.max(0, elapsed);
  for (const step of steps) {
    if (left < step.ms) {
      const part = left / step.ms;
      return {
        scale: last.scale + (step.scale - last.scale) * part,
        opacity: last.opacity + (step.opacity - last.opacity) * part,
      };
    }
    left -= step.ms;
    last = step;
  }
  return { scale: last.scale, opacity: last.opacity };
}

// A burst swells the way a heavy weight on a damped spring moves: slow to
// start, quick in the middle, easing off at the end.
const BURST_MASS = 50;
const BURST_TENSION = 280;
const BURST_FRICTION = 180;
/** How fast the spring loses its swing, per second. */
const BURST_DECAY = BURST_FRICTION / (2 * BURST_MASS);
/** How fast it swings, in radians per second. */
const BURST_SWING = Math.sqrt(BURST_TENSION / BURST_MASS - BURST_DECAY ** 2);

/** Milliseconds until a burst reaches full size, where it has faded away. */
export const BURST_MS = (1000 * (Math.PI - Math.atan(BURST_SWING / BURST_DECAY))) / BURST_SWING;

/**
 * How far a burst has swelled, from 0 at the start to 1 at BURST_MS.
 *
 * @param elapsed milliseconds since the burst began
 */
export function burstProgress(elapsed: number): number {
  if (elapsed <= 0) {
    return 0;
  }
  if (elapsed >= BURST_MS) {
    return 1;
  }
  const t = elapsed / 1000;
  const swing = Math.cos(BURST_SWING * t) + (BURST_DECAY / BURST_SWING) * Math.sin(BURST_SWING * t);
  return 1 - Math.exp(-BURST_DECAY * t) * swing;
}
