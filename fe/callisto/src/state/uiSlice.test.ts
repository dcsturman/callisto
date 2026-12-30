import {describe, expect, test} from "vitest";

import uiReducer, {setEvents, removeEvent, clearMessageEvents} from "state/uiSlice";
import type {Event} from "components/space/Effects";

const impact = (id: number): Event => ({id, kind: "ShipImpact", target: "Killer", position: [0, 0, 0]});
const beam = (id: number): Event => ({id, kind: "BeamHit", origin: [0, 0, 0], position: [0, 0, 0]});
const message = (id: number): Event => ({
  id,
  kind: "Message",
  content: "%s is destroyed.",
  category: "Destruction",
  ship: {name: "Killer"},
});

describe("event removal", () => {
  // Explosions finish in any order, each holding the list from when it
  // started. Removing by id against the store keeps one finishing from putting
  // back another that already finished.
  test("removing two events in turn leaves neither", () => {
    let state = uiReducer(undefined, setEvents([impact(1), beam(2), impact(3)]));
    state = uiReducer(state, removeEvent(1));
    state = uiReducer(state, removeEvent(3));
    expect(state.events?.map((e) => e.id)).toEqual([2]);
  });

  test("closing the results keeps explosions still running", () => {
    let state = uiReducer(undefined, setEvents([message(1), impact(2)]));
    state = uiReducer(state, clearMessageEvents());
    expect(state.events?.map((e) => e.id)).toEqual([2]);
  });
});
