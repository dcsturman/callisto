// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// The store first, as in the app: AddShip reaches it through a cycle.
import "state/store";
import { MunitionsEditor } from "components/controls/AddShip";
import { Weapon } from "lib/weapon";

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

const weapon = (kind: string) => ({ kind, mount: { Turret: 1 } }) as unknown as Weapon;
const carried = { missiles: 12, torpedoes: 0, sand: 0 };

const show = (weapons: Weapon[], changes = {}, setChanges = vi.fn()) => {
  act(() =>
    root.render(<MunitionsEditor weapons={weapons} carried={carried} changes={changes} setChanges={setChanges} />),
  );
  return setChanges;
};

const type = (name: string, value: string) => {
  const input = container.querySelector(`input[name="${name}"]`) as HTMLInputElement;
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
};

describe("MunitionsEditor", () => {
  it("is not shown for a ship that launches nothing", () => {
    show([weapon("Beam")]);
    expect(container.innerHTML).toBe("");
  });

  it("offers a count for each type her weapons fire", () => {
    show([weapon("Missile")]);
    const names = Array.from(container.querySelectorAll("input")).map((input) => input.name);
    expect(names).toEqual([
      "munitions-missiles",
      "munitions-advanced_missiles",
      "munitions-long_range_missiles",
      "munitions-ion_missiles",
      "munitions-nuclear_missiles",
    ]);
    expect(container.querySelector("summary")?.textContent).toBe("Munitions: 12 missiles");
  });

  it("reports only the counts that differ from what she carries", () => {
    const setChanges = show([weapon("Missile")], { ion_missiles: 6 });
    expect(container.querySelector("summary")?.textContent).toBe("Munitions: 18 missiles (12 standard, 6 ion)");
    type("munitions-nuclear_missiles", "3");
    expect(setChanges).toHaveBeenLastCalledWith({ ion_missiles: 6, nuclear_missiles: 3 });
    type("munitions-ion_missiles", "0");
    expect(setChanges).toHaveBeenLastCalledWith({});
  });
});
