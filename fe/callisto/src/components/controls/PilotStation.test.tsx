// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as React from "react";
import { act } from "react";
import { createRoot, Root } from "react-dom/client";
import { Provider } from "react-redux";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// The store first, as in the app: the module graph reaches it through a cycle.
import { store } from "state/store";
import { PilotStation } from "components/controls/ShipComputer";
import * as serverManager from "lib/serverManager";
import { Ship } from "lib/entities";
import { setTemplates } from "state/serverSlice";

vi.mock("components/controls/Helm", () => ({ Helm: () => null }));

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  store.dispatch(setTemplates({ Executor: { name: "Executor", displacement: 200, maneuver: 6, jump: 2 } } as never));
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
});

describe("the pilot's Evade and Assist Gunner", () => {
  it("says why an order needs more Thrust than she can make, and sends one that fits", () => {
    const send = vi.spyOn(serverManager, "setCrewActions").mockImplementation(() => {});
    // 146 Power less 20 and 6 leaves the drive its 120; 145 leaves it 5G.
    const ship = {
      name: "Executor",
      design: "Executor",
      plan: [],
      weapons: [],
      active_weapons: [],
      current_power: 145,
      basic_power_halved: true,
      current_sensors: "Advanced",
      current_maneuver: 6,
      dodge_thrust: 5,
      assist_gunners: false,
    } as unknown as Ship;
    act(() =>
      root.render(
        <Provider store={store}>
          <PilotStation ship={ship} />
        </Provider>,
      ),
    );
    expect(container.querySelector(".thrust-limit")!.textContent).toBe(
      "5G this round: the M-drive gets 119 of the 120 Power it needs.",
    );

    const assist = container.querySelectorAll<HTMLInputElement>("input[type=checkbox]")[0];
    act(() => assist.click());
    expect(send).not.toHaveBeenCalled();
    expect(container.querySelector("[role=alert]")!.textContent).toContain("That takes 6G and she can make 5G");

    const evade = container.querySelector<HTMLInputElement>("input[type=text]")!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(evade, "4");
      evade.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(send).toHaveBeenCalledWith("Executor", 4, false);
    expect(container.querySelector("[role=alert]")).toBeNull();
  });
});
