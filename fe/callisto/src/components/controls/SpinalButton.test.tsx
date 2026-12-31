// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// The store first: the card's module graph reaches it through a cycle that
// only resolves in this order, as it does in the app.
import "state/store";
import { WeaponButton } from "components/controls/WeaponUse";
import { mountsNamed } from "lib/shipDesignTemplates";
import { WEAPON_COLORS, Weapon, weaponToString } from "lib/weapon";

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

describe("a spinal mount on the gunner card", () => {
  it("is one button with its multiple, and says what it cannot attack", () => {
    act(() =>
      root.render(
        <WeaponButton weapon="Meson" mount={{ Spinal: 3 }} count={1} onClick={() => {}} disabled={false} />,
      ),
    );
    const button = container.querySelector("#Meson-spinal-button");
    expect(button).not.toBeNull();
    expect(button!.textContent).toContain("3×");
    // Its own icon, a barrel the length of the hull, not a bay's.
    const icon = button!.querySelector("svg.spinal-button");
    expect(icon).not.toBeNull();
    expect(icon!.getAttribute("data-testid")).toBe("spinal-icon");
    expect(button!.querySelector("svg.bay-button")).toBeNull();
    const tip = button!.getAttribute("data-tooltip-content") ?? "";
    expect(tip).toContain("Meson Spinal Mount (3×)");
    expect(tip).toContain("2,000 tons");
  });
});

describe("a mount without Power on the gunner card", () => {
  it("is grey, and says when it can fire", () => {
    act(() =>
      root.render(<WeaponButton weapon="Particle" mount="Barbette" count={0} onClick={() => {}} disabled unpowered />),
    );
    const button = container.querySelector<HTMLButtonElement>("#Particle-barbette-button")!;
    expect(button.disabled).toBe(true);
    expect(button.className).toContain("weapon-button-unpowered");
    expect(button.querySelector("svg")!.style.fill).not.toBe(WEAPON_COLORS.Particle);
    expect(button.getAttribute("data-tooltip-content")).toContain("from the next round");
  });
});

describe("which mount of a group takes the next order", () => {
  it("skips the ones ordered already and the ones without Power", () => {
    const pulse: Weapon = { mount: { Turret: 1 }, kind: "Pulse" };
    const beam: Weapon = { mount: { Turret: 1 }, kind: "Beam" };
    const weapons = [pulse, beam, pulse, pulse];
    expect(mountsNamed(weapons, weaponToString(pulse), [], [])).toEqual({ all: [0, 2, 3], ready: [0, 2, 3] });
    expect(mountsNamed(weapons, weaponToString(pulse), [2], [0])).toEqual({ all: [0, 2, 3], ready: [3] });
  });
});
