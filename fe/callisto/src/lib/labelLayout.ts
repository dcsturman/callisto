/** A name on the map, in pixels, with x to the right along the text and y up. */
export interface ScreenLabel {
  /** Left end of the text's baseline. */
  x: number;
  y: number;
  width: number;
  /** How far the label reaches above and below the baseline. */
  above: number;
  below: number;
}

/** A ball drawn on the map, in the same pixels. */
export interface ScreenBall {
  x: number;
  y: number;
  radius: number;
}

/** How far a label moves up or down between one try and the next, in pixels. */
const STEP = 2;

/** The farthest a label moves up or down to find room, in pixels. */
const REACH = 160;

/** Clear space left between a ball and a name moved past it, in pixels. */
const BALL_GAP = 6;

/**
 * Moves names that would print over each other apart.
 *
 * A name whose start is covered by a ball, as when ships touch side by side,
 * goes to the right of it. Then each name in turn takes the free place nearest
 * its own, up or down, so the first ones move least. A name with no free place
 * in reach stays where it is.
 *
 * @param labels the names, the most important first
 * @param balls every ball on the map
 * @returns how far to move each name, in the order given
 */
export function separateLabels(labels: ScreenLabel[], balls: ScreenBall[]): { dx: number; dy: number }[] {
  const placed: ScreenLabel[] = [];
  const leftToRight = [...balls].sort((a, b) => a.x - b.x);
  return labels.map((label) => {
    const x = leftToRight.reduce((left, ball) => (covers(ball, left, label) ? ball.x + ball.radius + BALL_GAP : left), label.x);
    // Only names that share some of its width can ever be in the way.
    const near = placed.filter((other) => x < other.x + other.width && other.x < x + label.width);
    const free = (dy: number) =>
      near.every((other) => label.y + dy - label.below >= other.y + other.above || label.y + dy + label.above <= other.y - other.below);
    let dy = 0;
    for (let offset = 0; offset <= REACH; offset += STEP) {
      if (free(-offset)) {
        dy = offset === 0 ? 0 : -offset;
        break;
      }
      if (free(offset)) {
        dy = offset;
        break;
      }
    }
    placed.push({ ...label, x, y: label.y + dy });
    return { dx: x - label.x, dy };
  });
}

/** Whether `ball` hides the first letter of `label`, were it to start at `left`. */
function covers(ball: ScreenBall, left: number, label: ScreenLabel): boolean {
  const middle = label.y + (label.above - label.below) / 2;
  const letter = label.above;
  return (
    Math.abs(ball.y - middle) < ball.radius && ball.x - ball.radius < left + letter && ball.x + ball.radius > left
  );
}
