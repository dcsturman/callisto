// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// The store first, as in the app: the module graph reaches it through a cycle.
import "state/store";
import { WarheadRow } from "components/controls/WeaponUse";
import type { TypeCount } from "lib/magazine";
import type { Warhead } from "lib/warheads";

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

const show = (held: TypeCount[], asked?: Warhead, onChoose = vi.fn()) => {
  act(() => root.render(<WarheadRow held={held} asked={asked} mount={1} onChoose={onChoose} />));
  return onChoose;
};
const options = () => Array.from(container.querySelectorAll("option")).map((option) => option.textContent);

describe("the type a launch throws", () => {
  it("shows nothing for standard missiles only, or an empty mount", () => {
    show([{ warhead: "Standard", count: 12 }]);
    expect(container.innerHTML).toBe("");
    show([]);
    expect(container.innerHTML).toBe("");
  });

  it("names a lone type without a choice", () => {
    show([{ warhead: "Ion", count: 12 }]);
    expect(container.textContent).toBe("type ion");
    expect(container.querySelector("select")).toBeNull();
  });

  it("offers each type held, the first one unless another was ordered", () => {
    const held: TypeCount[] = [
      { warhead: "Standard", count: 9 },
      { warhead: "Ion", count: 3 },
    ];
    const onChoose = show(held);
    const select = container.querySelector("select")!;
    expect(options()).toEqual(["standard (9)", "ion (3)"]);
    expect(select.value).toBe("Standard");
    act(() => {
      select.value = "Ion";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(onChoose).toHaveBeenCalledWith("Ion");
  });

  it("offers a way back when the type ordered has run out", () => {
    show([{ warhead: "Standard", count: 12 }], "Ion");
    expect(options()).toEqual(["standard (12)", "ion (0)"]);
    expect(container.querySelector("select")!.value).toBe("Ion");
  });
});
