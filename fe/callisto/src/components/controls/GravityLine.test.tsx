// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";
import { CollisionLine, CourseGravityLine, GravityLine, LandingLine } from "components/controls/GravityLine";
import { GravityReport } from "lib/gravity";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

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

function line(report: GravityReport): HTMLElement {
  act(() => root.render(<GravityLine report={report} />));
  return container.querySelector("[data-testid=gravity-line]") as HTMLElement;
}

describe("GravityLine", () => {
  it("shows the counter-burn and what it leaves, quietly when there is plenty left", () => {
    const shown = line({ body: "Earth", height: 14_172_000, pull: 0.096, burn: 0.096, thrust: 1 });
    expect(shown.textContent).toContain("Holding against Earth");
    expect(shown.textContent).toContain("counter-burn 0.10 G, 0.90 of 1.00 G left");
    expect(shown.textContent).toContain("14,172 km above Earth");
    expect(shown.className).toContain("course-banner-quiet");
  });

  it("is lifted once the burn takes more than half the drive", () => {
    expect(line({ body: "Earth", height: 2_000_000, pull: 0.6, burn: 0.6, thrust: 1 }).className).toContain(
      "course-banner-warn",
    );
  });

  it("is red when the drive cannot hold her", () => {
    const shown = line({ body: "Noricum", height: 1_000, pull: 0.99, burn: 0, thrust: 0 });
    expect(shown.textContent).toContain("Falling toward Noricum");
    expect(shown.className).toContain("course-banner-danger");
  });
});

describe("CourseGravityLine", () => {
  function course(gravity: Parameters<typeof CourseGravityLine>[0]["gravity"]): HTMLElement {
    act(() => root.render(<CourseGravityLine gravity={gravity} />));
    return container.querySelector("[data-testid=course-gravity]") as HTMLElement;
  }

  it("says what the course was planned with and what the pull takes", () => {
    const shown = course({ strongest_pull: 0.36, planned_thrust: 5.64, thrust: 6 });
    expect(shown.textContent).toContain("planned at 5.64 of 6.00 G");
    expect(shown.textContent).toContain("up to 0.36 G");
    expect(shown.className).toContain("course-banner-quiet");
  });

  it("warns when the pull takes more than half the drive", () => {
    expect(course({ strongest_pull: 0.7, planned_thrust: 0.3, thrust: 1 }).className).toContain("course-banner-warn");
  });

  it("is red for a course that runs into a body", () => {
    const shown = course({ strongest_pull: 1, planned_thrust: 5, thrust: 6, impact: "Earth" });
    expect(shown.textContent).toContain("runs into Earth");
    expect(shown.className).toContain("course-banner-danger");
  });
});

describe("GravityLine's red line", () => {
  it("shows the red line when the drive cannot hold her at the surface", () => {
    const shown = line({ body: "Earth", height: 20_000_000, pull: 0.05, burn: 0.05, thrust: 0.1, red_line: 13_800_000 });
    expect(shown.textContent).toContain("red line 13,800 km");
  });
});

describe("GravityLine for a ship with grav-comp off", () => {
  const falling = (path: { low: number; high?: number }) =>
    line({ body: "Earth", height: 640_000, pull: 0.83, burn: 0, thrust: 1, falling: path });

  it("says she is in orbit when her path is near enough a circle", () => {
    const shown = falling({ low: 624_000, high: 650_000 });
    expect(shown.textContent).toContain("Grav-comp off round Earth");
    expect(shown.textContent).toContain("in orbit, 624 to 650 km up");
    expect(shown.textContent).toContain("no counter-burn");
    // Grav-comp off is what she was told to do: it is not an alarm.
    expect(shown.className).toContain("course-banner-quiet");
  });

  it("gives both ends of a path that is not a circle, as on the way down to an orbit", () => {
    expect(falling({ low: 637_000, high: 14_100_000 }).textContent).toContain("between 637 and 14,100 km up");
  });

  it("says so when the planet does not hold her", () => {
    expect(falling({ low: 900_000 }).textContent).toContain("not held by it");
  });
});

describe("CollisionLine", () => {
  function warn(turns: number, doomed: boolean, safetiesOff: boolean): HTMLElement {
    act(() => root.render(<CollisionLine warning={{ body: "Earth", turns, doomed }} safetiesOff={safetiesOff} />));
    return container.querySelector("[data-testid=collision-line]") as HTMLElement;
  }

  it("warns in amber while the computer has yet to act", () => {
    const shown = warn(4, false, false);
    expect(shown.textContent).toContain("Earth in 4 turns");
    expect(shown.textContent).toContain("will take the helm 2 turns out");
    expect(shown.className).toContain("course-banner-warn");
  });

  it("is red once the computer takes the helm", () => {
    const shown = warn(2, false, false);
    expect(shown.textContent).toContain("taking the helm");
    expect(shown.className).toContain("course-banner-danger");
  });

  it("says so when the safeties are off or nothing will save her", () => {
    expect(warn(3, false, true).textContent).toContain("the safeties are off");
    expect(warn(1, true, false).textContent).toContain("nothing she can do will avoid it");
  });
});

describe("LandingLine", () => {
  it("says where she is landing, and where she has landed", () => {
    act(() => root.render(<LandingLine landing="Earth" />));
    expect(container.textContent).toContain("Landing on Earth");
    act(() => root.render(<LandingLine landed="Earth" />));
    expect(container.textContent).toContain("Landed on Earth");
    expect(container.textContent).toContain("lift off");
  });
});
