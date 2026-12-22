import {describe, expect, test} from "vitest";
import {
  accelerationOf,
  describeOperation,
  endsGravCompOff,
  gravCompOff,
  FlightPlan,
  landsOn,
  loudestBurn,
  scalePlan,
  secondsOf,
} from "lib/plan";

const orbit: FlightPlan = [
  [[0.74, 0, 0], 6568],
  {GravCompOff: {acceleration: [0, 0, 1], seconds: 105}},
  {GravCompOff: {acceleration: [0, 0, 0], seconds: 4838}},
  {GravCompOff: {acceleration: [0, 0, 0]}},
];
const landing: FlightPlan = [[[0, -2, 0], 300], {SetDown: {body: "Earth"}}];

describe("a flight plan", () => {
  test("says what each operation adds and how long it takes", () => {
    expect(orbit.map(accelerationOf)).toEqual([
      [0.74, 0, 0],
      [0, 0, 1],
      [0, 0, 0],
      [0, 0, 0],
    ]);
    // One with no end has no length; a setting down takes no time.
    expect(orbit.map(secondsOf)).toEqual([6568, 105, 4838, null]);
    expect(landing.map(secondsOf)).toEqual([300, 0]);
    expect(orbit.map(gravCompOff)).toEqual([false, true, true, true]);
  });

  test("knows how it ends", () => {
    expect(endsGravCompOff(orbit)).toBe(true);
    expect(endsGravCompOff(landing)).toBe(false);
    expect(landsOn(landing)).toBe("Earth");
    expect(landsOn(orbit)).toBeUndefined();
  });

  test("counts her thrust as the loudest of its first two burns", () => {
    expect(loudestBurn(orbit)).toBeCloseTo(1);
    expect(loudestBurn([[[0, 0, 0], 0]])).toBe(0);
  });

  test("converts every burn between G and m/s^2, and drops a missing second burn", () => {
    const idle = {GravCompOff: {acceleration: [0, 0, 0] as [number, number, number]}};
    const sent = scalePlan([[[1, 0, 0], 60], null, {GravCompOff: {acceleration: [0, 2, 0], seconds: 5}}, idle], 10);
    expect(sent).toEqual([[[10, 0, 0], 60], {GravCompOff: {acceleration: [0, 20, 0], seconds: 5}}, idle]);
  });

  test("reads as one line an operation", () => {
    expect([...orbit, ...landing].map(describeOperation)).toEqual([
      "6568s @ ( 0.74,  0.00,  0.00)",
      " 105s @ ( 0.00,  0.00,  1.00) grav-comp off",
      "4838s drive idle, grav-comp off",
      "then drive idle, grav-comp off",
      " 300s @ ( 0.00, -2.00,  0.00)",
      "then sets down on Earth",
    ]);
  });
});
