import {describe, expect, test} from "vitest";

import {
  PowerBudgetDesign,
  PowerBudgetShip,
  isPowered,
  driveThrust,
  powerDemand,
  powerLines,
  powerSpare,
  samePowerSystem,
  usableThrust,
  weaponMountPower,
} from "lib/power";
import {Weapon, WeaponModifier, createWeapon} from "lib/weapon";

// Executor's shape: 200 tons, Thrust 6, jump 2, Advanced sensors, a particle
// barbette and a mixed missile/sand turret.
const design = {displacement: 200, maneuver: 6, jump: 2};
const weapons: Weapon[] = [
  createWeapon("Particle", "Barbette"),
  {mount: {Turret: 3}, guns: [{kind: "Missile"}, {kind: "Missile"}, {kind: "Sand"}]},
];
const ship = (over: Partial<PowerBudgetShip> = {}): PowerBudgetShip => ({
  current_power: 260,
  current_sensors: "Advanced",
  active_weapons: [true, true],
  ...over,
});

const drawOf = (lines: ReturnType<typeof powerLines>, label: string) =>
  lines.find((line) => line.label.startsWith(label))?.draw;

describe("the power budget", () => {
  // The client's figures have to match the server's, since the server decides
  // what the ship can actually do.
  test("matches High Guard's figures", () => {
    const lines = powerLines(ship(), design, weapons);
    expect(drawOf(lines, "Basic")).toBe(40);
    expect(drawOf(lines, "Sensors")).toBe(6);
    expect(drawOf(lines, "M-drive")).toBe(120);
    expect(drawOf(lines, "J-drive")).toBe(40);
    expect(weaponMountPower(weapons[0])).toBe(15);
    expect(weaponMountPower(weapons[1])).toBe(1);
  });

  test("a small hull's drive draws its tenth per Thrust, rounded up", () => {
    const fighter = {displacement: 16, maneuver: 8, jump: 0};
    expect(drawOf(powerLines(ship({active_weapons: []}), fighter, []), "M-drive")).toBe(13);
  });

  test("a small craft's firmpoint weapon draws a quarter less, rounded up", () => {
    const fighter = {displacement: 10, maneuver: 6, jump: 0};
    const laser = [createWeapon("Pulse", "FixedMount")];
    expect(drawOf(powerLines(ship({active_weapons: [true]}), fighter, laser), "Pulse")).toBe(3);
  });

  test("energy efficient guns draw less, to a quarter, and inefficient ones more", () => {
    const pulse = (modifiers?: WeaponModifier[]): Weapon => ({
      mount: {Turret: 3},
      guns: [0, 1, 2].map(() => ({kind: "Pulse", modifiers})),
    });
    expect(weaponMountPower(pulse())).toBe(13);
    expect(weaponMountPower(pulse(["EnergyEfficient", "EnergyEfficient", "HighYield"]))).toBe(7);
    expect(weaponMountPower(pulse(Array(5).fill("EnergyEfficient")))).toBe(4);
    expect(weaponMountPower(pulse(["EnergyInefficient"]))).toBe(16);
  });

  test("the jump drive is shown but not counted until the ship jumps", () => {
    const lines = powerLines(ship(), design, weapons);
    expect(lines.some((line) => line.onDemand)).toBe(true);
    expect(powerDemand(lines)).toBe(40 + 6 + 120 + 15 + 1);
  });

  test("a system the engineer shut down stops drawing", () => {
    const lines = powerLines(ship({offline: [{Weapon: 0}]}), design, weapons);
    expect(powerDemand(lines)).toBe(40 + 6 + 120 + 1);
    expect(lines.find((line) => line.label.includes("Particle"))?.online).toBe(false);
  });

  test("basic systems can be halved but never switched off", () => {
    const lines = powerLines(ship({basic_power_halved: true}), design, weapons);
    expect(drawOf(lines, "Basic")).toBe(20);
    expect(lines.find((line) => line.system === "Basic")?.switchable).toBe(false);
  });

  test("a weapon knocked out by damage draws nothing", () => {
    const lines = powerLines(ship({active_weapons: [false, true]}), design, weapons);
    expect(lines.find((line) => line.label.includes("Particle"))?.online).toBe(false);
  });
});

describe("what the plant can actually feed", () => {
  // The order is fixed: life support, sensors, weapons, then the drive, which
  // is the one system a partial share still moves.
  test("a damaged plant starves what it cannot feed and the drive takes the rest", () => {
    const lines = powerLines(ship({current_power: 100}), design, weapons);
    const line = (label: string) => lines.find((l) => l.label.startsWith(label))!;

    expect(line("Basic").received).toBe(40);
    expect(line("Sensors").received).toBe(6);
    expect(line("Particle").received).toBe(15);
    // 100 less life support, sensors, the barbette and the turret's own 1.
    expect(line("M-drive").received).toBe(38);
    expect(isPowered(line("M-drive"))).toBe(true);
  });

  test("a system that cannot have its full draw gets nothing", () => {
    // 44 runs life support and nothing else: the sensors need 6 and there
    // are 4 left.
    const lines = powerLines(ship({current_power: 44}), design, weapons);
    const sensors = lines.find((l) => l.label.startsWith("Sensors"))!;
    expect(sensors.received).toBe(0);
    expect(isPowered(sensors)).toBe(false);
  });

  test("the jump drive is not counted against the running total", () => {
    const lines = powerLines(ship(), design, weapons);
    expect(powerSpare(ship(), lines)).toBe(260 - 182);
    expect(lines.find((l) => l.label.startsWith("J-drive"))!.received).toBe(0);
  });
});

describe("ship features that draw power", () => {
  const withHologram = {
    ...design,
    features: [{name: "Holographic hull", power: 100, default_on: false}],
  };

  test("a system that is switched off draws nothing and sits before the drive", () => {
    const lines = powerLines(ship({offline: [{Feature: 0}]}), withHologram, weapons);
    const hologram = lines.find((l) => l.label === "Holographic hull")!;
    expect(hologram.online).toBe(false);
    expect(hologram.received).toBe(0);
    expect(lines.findIndex((l) => l.label === "Holographic hull")).toBeLessThan(
      lines.findIndex((l) => l.system === "Maneuver")
    );
  });

  test("switched on, it is fed in full and the drive takes what is left", () => {
    const lines = powerLines(ship(), withHologram, weapons);
    const hologram = lines.find((l) => l.label === "Holographic hull")!;
    expect(hologram.received).toBe(100);
    expect(isPowered(hologram)).toBe(true);
    // 260 less 40 life support, 6 sensors, 16 guns and 100 hologram leaves 98.
    expect(lines.find((l) => l.system === "Maneuver")!.received).toBe(98);
    expect(driveThrust({...ship(), current_maneuver: 6}, withHologram, weapons)).toBe(4);
  });

  test("with too little left for all of it, it gets nothing and the drive takes the rest", () => {
    const lines = powerLines(ship({current_power: 150}), withHologram, weapons);
    expect(lines.find((l) => l.label === "Holographic hull")!.received).toBe(0);
    expect(lines.find((l) => l.system === "Maneuver")!.received).toBe(88);
  });
});

describe("screens, planetoids and efficient drives", () => {
  const monitor: PowerBudgetDesign = {
    displacement: 50_000,
    maneuver: 6,
    jump: 0,
    screens: [...Array(300).fill("Meson"), ...Array(9).fill("NuclearDamper")],
    screen_energy_efficient: {Meson: 2},
    drive_energy_efficient: 1,
    hull_configuration: "BufferedPlanetoid",
    features: [{name: "Launch tube", power: 500, default_on: false, kind: {LaunchTube: {craft_tons: 50, count: 1}}}],
  };
  const big = ship({current_power: 100_000});

  test("each kind of screen is a line, less 25% for each Energy Efficient advantage", () => {
    const lines = powerLines(big, monitor, []);
    expect(lines.find((l) => samePowerSystem(l.system, {Screens: "Meson"}))?.draw).toBe(4_500);
    expect(lines.find((l) => samePowerSystem(l.system, {Screens: "NuclearDamper"}))?.label).toBe(
      "Nuclear dampers x9"
    );
  });

  test("a buffered planetoid runs basic systems on the 65% it can use", () => {
    const lines = powerLines(big, monitor, []);
    expect(lines.find((l) => l.system === "Basic")?.draw).toBe(6_500);
  });

  test("an Energy Efficient drive draws a quarter less, after the screens and the launch tube", () => {
    const lines = powerLines(big, monitor, []);
    const drive = lines.findIndex((l) => l.system === "Maneuver");
    expect(lines[drive].draw).toBe(22_500);
    expect(lines.findIndex((l) => l.label === "Launch tube")).toBeLessThan(drive);
    expect(lines.findIndex((l) => samePowerSystem(l.system, {Screens: "Meson"}))).toBeLessThan(drive);
  });
});

describe("a battery that has lost mounts", () => {
  const battery: Weapon[] = [{...createWeapon("Beam", {Turret: 1}), count: 4}];
  const draw = (over: Partial<PowerBudgetShip>) =>
    powerLines(ship({active_weapons: [true], ...over}), design, battery).find((line) => typeof line.system === "object")!
      .draw;

  test("draws for the mounts it has left, and never for fewer than one", () => {
    const whole = draw({});
    expect(draw({mounts_down: [1]})).toBe((whole * 3) / 4);
    expect(draw({mounts_down: [4]})).toBe(whole / 4);
    expect(draw({active_weapons: [false]})).toBe(whole / 4);
  });
});

describe("the thrust the pilot can use", () => {
  const hit = {...ship({current_power: 146, basic_power_halved: true, offline: [{Weapon: 0}]}), current_maneuver: 6};

  test("a drive one Power short loses its last G, and says why", () => {
    expect(usableThrust(hit, design, weapons)).toEqual({
      usable: 5,
      shortage: "the M-drive gets 119 of the 120 Power it needs",
    });
    expect(usableThrust({...hit, current_power: 147}, design, weapons)).toEqual({usable: 6, shortage: null});
  });

  test("an overload adds to it, and damage to the drive is not a shortage", () => {
    expect(usableThrust({...hit, temporary_maneuver: 1}, design, weapons).usable).toBe(6);
    expect(usableThrust({...hit, current_maneuver: 4}, design, weapons)).toEqual({usable: 4, shortage: null});
  });

  test("a drive switched off says so", () => {
    expect(usableThrust({...hit, offline: ["Maneuver"]}, design, weapons)).toEqual({
      usable: 0,
      shortage: "the M-drive is switched off",
    });
  });
});
