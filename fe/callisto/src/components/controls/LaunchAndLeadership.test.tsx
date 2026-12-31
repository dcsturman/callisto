// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// The store first, as in the app: the module graph reaches it through a cycle.
import "state/store";
import { LeadershipHeading, SalvoSelect } from "components/controls/WeaponUse";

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

describe("how many a launch throws", () => {
  const show = (full: number | null, asked: number | null, onChoose = vi.fn()) => {
    act(() => root.render(<SalvoSelect full={full} asked={asked} mount={1} onChoose={onChoose} />));
    return onChoose;
  };

  it("shows nothing for a mount with no choice", () => {
    show(1, null);
    expect(container.innerHTML).toBe("");
    show(null, null);
    expect(container.innerHTML).toBe("");
  });

  it("says what the number is, and gives a full salvo as null", () => {
    const onChoose = show(3, 1);
    expect(container.textContent).toMatch(/^launch/);
    const select = container.querySelector("select")!;
    expect(select.value).toBe("1");
    act(() => {
      select.value = "3";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(onChoose).toHaveBeenCalledWith(null);
  });
});

describe("the heading over the captain's boxes", () => {
  const status = (rolled: boolean, points: number, used: number) => {
    act(() => root.render(<LeadershipHeading rolled={rolled} points={points} used={used} />));
    return container.querySelector(".boost-column-status")!.textContent;
  };

  it("says how much Leadership is spent", () => {
    expect(status(false, 0, 0)).toBe("not rolled yet");
    expect(status(true, 0, 0)).toBe("none this round");
    expect(status(true, 2, 1)).toBe("1 of 2 used");
    expect(status(true, 2, 3)).toBe("2 of 2 used");
  });
});
