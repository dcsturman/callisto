// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

import { MissileFire, RoundSummary, RoundSummaryView } from "components/space/RoundSummary";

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

const fighter = (name: string, by: string) => ({
  ship: { name, team: "Red" as const },
  by: { name: by, team: "Blue" as const },
  squadron: "Bastion 1",
  tons: 10,
});

const SUMMARY: RoundSummary = {
  losses: [
    { ship: { name: "Cleon", team: "Red" }, by: { name: "Sirocco", team: "Blue" }, tons: 75000 },
    fighter("Bastion 1-01", "Intrepid"),
    fighter("Bastion 1-02", "Intrepid"),
    fighter("Bastion 1-03", "Dauntless"),
  ],
  damaged: [
    {
      ship: { name: "Hadrian", team: "Blue" },
      hull_lost: 758,
      hull: 30492,
      max_hull: 31250,
      criticals: 2,
      by: [{ name: "Cleon", team: "Red" }],
      tons: 50000,
    },
  ],
  fire: [
    { team: "Blue", attacks: 1776, hits: 803, hull: 13702, criticals: 377, intercepted: 306, kills: 4 },
    { team: "Red", attacks: 110, hits: 78, hull: 758, criticals: 2, intercepted: 0, kills: 0 },
  ],
};

describe("the round summary", () => {
  it("rolls small craft up by squadron, with who got them", () => {
    act(() => root.render(<RoundSummaryView summary={SUMMARY} onShip={() => {}} />));
    const text = container.textContent ?? "";
    expect(text).toContain("Red lost 4");
    expect(text).toContain("Bastion 1 · 3 craft");
    expect(text).toContain("Intrepid ×2");
    // The capital is her own row, by whoever took the most hull off her.
    expect(text).toMatch(/Cleon\s*by Sirocco/);
    expect(text).toContain("−758 · 30,492/31,250");
    expect(text).toContain("2 crits");
    expect(text).toContain("1,776");
    expect(text).toContain("45%");
  });

  it("hands a ship's name on, to open her lines", () => {
    const opened: string[] = [];
    act(() => root.render(<RoundSummaryView summary={SUMMARY} onShip={(name) => opened.push(name)} />));
    const hadrian = [...container.querySelectorAll("button.summary-ship")].find((b) => b.textContent === "Hadrian");
    act(() => (hadrian as HTMLButtonElement).click());
    expect(opened).toEqual(["Hadrian"]);
  });

  it("says so when nobody fired", () => {
    act(() => root.render(<RoundSummaryView summary={null} onShip={() => {}} />));
    expect(container.textContent).toContain("Nobody fired on anybody this round.");
  });

  const missiles = (at: string, rounds_ago: number, counts: Partial<MissileFire>): MissileFire => ({
    by: { name: "Claw 04", team: "Red" },
    at: { name: at, team: "Blue" },
    kind: "Missile",
    rounds_ago,
    launched: 0,
    jammed: 0,
    hits: 0,
    ...counts,
  });

  it("says missiles were launched or jammed when nothing landed", () => {
    const summary = { missiles: [missiles("Dauntless", 0, { launched: 2, jammed: 1 })] };
    act(() => root.render(<RoundSummaryView summary={summary} onShip={() => {}} />));
    const text = container.textContent ?? "";
    expect(text).toContain("Red: 2 missiles launched, 1 missile jammed.");
    expect(text).not.toContain("Nobody fired");
  });

  it("names the launcher when the row credits another ship", () => {
    const summary: RoundSummary = {
      losses: [{ ship: { name: "Krait", team: "Blue" }, by: { name: "Hunter", team: "Red" }, tons: 1000 }],
      damaged: [
        {
          ...SUMMARY.damaged![0],
          by: [
            { name: "Hunter", team: "Red" },
            { name: "Claw 04", team: "Red" },
          ],
        },
      ],
      missiles: [missiles("Krait", 1, { hits: 1 }), missiles("Hadrian", 1, { hits: 2 })],
    };
    act(() => root.render(<RoundSummaryView summary={summary} onShip={() => {}} />));
    expect(container.textContent).toMatch(/Krait by Hunter with 1 missile from Claw 04, launched last round/);
    expect(container.querySelector(".summary-hurt")?.textContent).toContain(
      "with 2 missiles from Claw 04, launched last round"
    );
  });

  it("lists missiles without a side when their launcher is gone", () => {
    const summary = { missiles: [missiles("Dauntless", 1, { by: { name: "Claw 04" }, jammed: 1 })] };
    act(() => root.render(<RoundSummaryView summary={summary} onShip={() => {}} />));
    expect(container.textContent).toContain("1 missile jammed.");
    expect(container.textContent).not.toContain("No side");
  });

  it("says when a missile that hit was launched in an earlier round", () => {
    const hurt = (name: string) => ({ ...SUMMARY.damaged![0], ship: { name, team: "Blue" as const } });
    const summary: RoundSummary = {
      damaged: [hurt("Krait"), hurt("Taipan")],
      losses: [{ ship: { name: "Mamba", team: "Blue" }, by: { name: "Claw 04", team: "Red" }, tons: 1000 }],
      missiles: [
        missiles("Krait", 1, { by: { name: "Cleon", team: "Red" }, hits: 1 }),
        missiles("Taipan", 0, { launched: 1, hits: 1 }),
        missiles("Mamba", 2, { hits: 3 }),
      ],
    };
    act(() => root.render(<RoundSummaryView summary={summary} onShip={() => {}} />));
    const [krait, taipan] = [...container.querySelectorAll(".summary-hurt")].map((row) => row.textContent);
    expect(krait).toContain("with 1 missile launched last round");
    expect(taipan).not.toContain("launched");
    expect(container.textContent).toMatch(/Mamba by Claw 04 with 3 missiles launched 2 rounds ago/);
  });
});
