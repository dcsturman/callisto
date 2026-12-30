// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import * as React from "react";
import { act } from "react";
import { createRoot, Root } from "react-dom/client";
import { Provider } from "react-redux";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// The store before the component: entering the slice ring through a slice
// leaves the store with no `actions` reducer.
import { store } from "state/store";
import { JumpBoard } from "components/controls/JumpBoard";
import { setEntities, setTemplates } from "state/serverSlice";
import { Planet, Ship } from "lib/entities";

let container: HTMLDivElement;
let root: Root;

const courier = {
  name: "Swift Reply",
  design: "Courier",
  position: [0, 0, 0],
  velocity: [0, 0, 0],
  current_jump: 2,
  current_fuel: 40,
  plan: [[[0, 0, 0], 0]],
} as unknown as Ship;

function show(jumpSpeed?: { star: string; speed: number; dm: number }, planets: Planet[] = []) {
  store.dispatch(
    setEntities({
      ships: [courier],
      missiles: [],
      planets,
      metadata: { name: "test", description: "", owner: "" },
      filename: "",
      round: 1,
      ...(jumpSpeed == null ? {} : { jump_speed: { "Swift Reply": jumpSpeed } }),
    }),
  );
  act(() => {
    root.render(
      <Provider store={store}>
        <JumpBoard ship={courier} />
      </Provider>,
    );
  });
}

const speedLine = () =>
  Array.from(container.querySelectorAll(".jump-condition")).find((line) => line.textContent?.includes("Speed"));

beforeEach(() => {
  store.dispatch(setTemplates({ Courier: { name: "Courier", jump: 2, displacement: 100 } } as never));
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe("the jump panel", () => {
  it("shows the DM her speed puts on the jump, without calling it a shorter jump", () => {
    show({ star: "Halcyon", speed: 32_000, dm: -1 });
    const line = speedLine()!;
    expect(line.textContent).toContain("32.0 km/s from Halcyon: DM-1 to the jump check");
    expect(line.className).toContain("jump-condition-limited");
    expect(container.textContent).not.toContain("only");
  });

  it("says there is no DM under 10 km/s", () => {
    show({ star: "Halcyon", speed: 4_000, dm: 0 });
    expect(speedLine()!.textContent).toContain("no DM (under 10 km/s)");
    expect(speedLine()!.className).not.toContain("jump-condition-limited");
  });

  it("leaves speed out where there is no star", () => {
    show();
    expect(speedLine()).toBeUndefined();
  });

  it("names the limit that holds her back and how deep inside it she is", () => {
    const body = (name: string, x: number, radius: number) =>
      ({ name, position: [x, 0, 0], radius }) as unknown as Planet;
    show(undefined, [body("Moon", 3e8, 1e6), body("Star", 1e12, 6e9)]);
    expect(container.textContent).toContain("200 million km inside Star's limit");
    show(undefined, [body("Moon", 3e8, 1e6)]);
    expect(container.textContent).toContain("100,000 km clear of Moon's limit");
  });
});
