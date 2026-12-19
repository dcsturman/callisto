// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";
import { GravityLine } from "components/controls/GravityLine";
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
