import * as React from "react";
import {useMemo} from "react";

import {Ship} from "lib/entities";
import {isUndetected} from "lib/contacts";
import {attackingGuns, gunReaches} from "lib/gunnery";
import {RANGE_BAND_RULES} from "lib/weaponRules";
import {bandName, rangeBetween} from "lib/range";
import {mountsWithoutPower} from "lib/power";
import {liveMounts} from "lib/crewStrength";
import {shipWeapons} from "lib/shipDesignTemplates";
import {Term, describeTerms, shotTerms, totalDm} from "lib/shotTerms";
import {isUniformWeapon, weaponKindLabel, weaponMounts, weaponToString} from "lib/weapon";
import {WeaponGlyph} from "components/controls/WeaponGlyph";
import {useAppDispatch, useAppSelector} from "state/hooks";
import {entitiesSelector, templatesSelector} from "state/serverSlice";
import {setShowAlliesOnTargets} from "state/uiSlice";

/**
 * What the gunner needs before pressing a button.
 *
 * Everything here existed somewhere else: the range in the 3D view, the
 * target's armour in its dossier, whether a mount even reaches in the rules
 * tables, the lock on the sensop's card. A gunner choosing a shot had to
 * assemble it from four places, so this assembles it in one -- per target,
 * how far, which way it is going, what the range does to the roll, and which
 * of our mounts can touch it.
 */
export function TargetBoard(args: {ship: Ship}) {
  const entities = useAppSelector(entitiesSelector);
  const templates = useAppSelector(templatesSelector);
  const proposedPlan = useAppSelector((state) => state.ui.proposedPlan);
  // Our own squadron is not what a gunner is looking at, so it is off by
  // default and one tick away when a referee wants the whole picture.
  const showAllies = useAppSelector((state) => state.ui.showAlliesOnTargets ?? false);
  const dispatch = useAppDispatch();

  const weapons = useMemo(() => shipWeapons(args.ship, templates), [args.ship, templates]);
  const unpowered = useMemo(
    () => mountsWithoutPower(args.ship, templates[args.ship.design], weapons),
    [args.ship, templates, weapons],
  );
  const ourHull = templates[args.ship.design]?.displacement;

  // What we are doing about being shot at, which applies to every attacker.
  const ourDodge = args.ship.dodge_thrust > 0 ? -(args.ship.crew?.pilot ?? 0) : 0;
  const ourEvade = -(args.ship.software_running?.find((s) => s.kind === "Evade")?.level ?? 0);

  const rows = useMemo(
    () =>
      entities.ships
        .filter((other) => other.name !== args.ship.name)
        .filter(
          (other) =>
            showAllies || args.ship.team == null || other.team !== args.ship.team
        )
        // Nothing can be fired at what has not been found.
        .filter((other) => !isUndetected(args.ship, other))
        .map((other) => {
          const range = rangeBetween(args.ship, other, proposedPlan?.plan);
          const band = bandName(range.now);
          const endBand = bandName(range.next);
          const design = templates[other.design];

          // Their armament, and what each kind of gun would roll against us
          // from where they are. Who is firing it is theirs to know.
          const theirGuns = shipWeapons(other, templates).flatMap((weapon) =>
            attackingGuns(weapon, design?.displacement)
              .filter((gun) => gunReaches(gun, band))
              .flatMap((gun) => {
                const them = {ship: other, design};
                const us = {ship: args.ship, design: templates[args.ship.design]};
                const shot = shotTerms(gun, weapon.mount, them, us, range.now);
                if (shot == null) {
                  return [];
                }
                const terms: Term[] = [
                  ...shot,
                  ["our pilot evading", ourDodge],
                  ["our Evade software", ourEvade],
                ];
                const what = isUniformWeapon(weapon) ? "" : `, firing ${weaponKindLabel(gun.kind)},`;
                return [{
                  weapon,
                  kind: gun.kind,
                  dm: totalDm(terms),
                  why: `${weaponToString(weapon)}${what} against us: ${describeTerms(
                    terms,
                    "no modifiers"
                  )} — not counting their gunner's skill, crew losses or software.`,
                }];
              })
          );

          return {
            name: other.name,
            team: other.team,
            metres: range.now,
            band,
            endBand,
            closing: range.next < range.now,
            locked: args.ship.sensor_locks?.includes(other.name) ?? false,
            armour: other.current_armor,
            screens: design?.screens?.length ?? 0,
            theirGuns,
          };
        })
        .sort((a, b) => a.metres - b.metres),
    [entities.ships, args.ship, templates, proposedPlan, showAllies, ourDodge, ourEvade]
  );

  const allyToggle = (
    <label className="target-allies" title="Show the ships on our own side as well">
      <input
        type="checkbox"
        checked={showAllies}
        onChange={(event) => dispatch(setShowAlliesOnTargets(event.target.checked))}
      />
      allies
    </label>
  );

  if (rows.length === 0) {
    return (
      <>
        <p className="sensor-empty" data-tutorial="target-board">
          {showAllies ? "No contacts." : "No hostile contacts."}
        </p>
        {allyToggle}
      </>
    );
  }

  return (
    <>
    <ul className="target-rows" data-tutorial="target-board">
      {rows.map((row) => (
        <li key={row.name} className="target-row">
          <div className="target-head">
            <span className="target-name">{row.name}</span>
            {row.locked && (
              <span className="target-lock" title="Sensor lock: DM+2 to attacks on this ship">
                lock
              </span>
            )}
            <span className="target-range" title={`${Math.round(row.metres).toLocaleString("en-US")} m`}>
              {Math.round(row.metres / 1000).toLocaleString("en-US")} km
            </span>
          </div>
          <div className="target-detail">
            <span
              className={`target-band target-band-${row.band.replace(" ", "-").toLowerCase()}`}
              title={`The band it is in now, at ${Math.round(row.metres / 1000).toLocaleString(
                "en-US"
              )} km. Orders are given at this range; they resolve at the one beside it.`}>
              {row.band}
            </span>
            <span className="target-dm" title="What the range does to an attack roll">
              DM {RANGE_BAND_RULES[row.band].attackDm >= 0 ? "+" : ""}
              {RANGE_BAND_RULES[row.band].attackDm}
            </span>
            {/* Where it will be when the round ends: a shot is ordered now
                and resolved then, and a target that is opening may be out of
                a mount's reach by the time it fires. The band is named only
                when it changes -- "Long ... Long" was the same word twice,
                and the arrow alone says which way it is going. */}
            <span
              className="target-trend"
              title={`${row.closing ? "Closing" : "Opening"}. ${
                row.endBand === row.band
                  ? `Still ${row.endBand} when the round ends, which is the range this round's shots are resolved at.`
                  : `${row.endBand} when the round ends, which is the range this round's shots are resolved at.`
              }`}>
              {row.closing ? "▼" : "▲"}
              {row.endBand === row.band ? "" : ` ${row.endBand}`}
            </span>
            <span className="target-defence" title="Armour, and screens fitted">
              armour {row.armour}
              {row.screens > 0 ? ` · ${row.screens} screen${row.screens === 1 ? "" : "s"}` : ""}
            </span>
            {/* Ours, at the end of the line: which mounts can touch it at
                the band it is in now. A launcher always reaches, since the
                salvo flies to the target. */}
            <span className="target-reach">
              {weapons.map((weapon, index) => {
                const guns = attackingGuns(weapon, ourHull);
                const reaching = guns.filter((gun) => gunReaches(gun, row.band));
                const powered = !unpowered.includes(index);
                const lost = liveMounts(args.ship, index, weaponMounts(weapon)) === 0;
                const can = reaching.length > 0 && powered && !lost;
                // A mixed turret can be in reach with one of its guns and not another.
                const which =
                  can && reaching.length < guns.length
                    ? ` with ${reaching.map((gun) => weaponKindLabel(gun.kind)).join(", ")} only`
                    : "";
                return (
                  <span
                    key={index}
                    className={can ? "target-reach-yes" : reaching.length > 0 ? "target-reach-off" : "target-reach-no"}
                    title={`Ours: ${weaponToString(weapon)} — ${
                      can
                        ? `in reach${which}`
                        : guns.length === 0
                          ? "defence only"
                          : lost
                            ? "knocked out"
                          : !powered
                            ? "no power, so it cannot fire this round"
                            : `out of reach at ${row.band}`
                    }`}>
                    <WeaponGlyph weapon={weapon} />
                  </span>
                );
              })}
            </span>
          </div>
          {/* Theirs: what can reach us from there, and what it would roll.
              Drawn the way Contact Detail draws armament, so a turret means
              the same thing on both cards. */}
          {row.theirGuns.length > 0 && (
            <div className="target-theirs" title="What they can shoot back with from this range">
              {row.theirGuns.map((gun, index) => (
                <span key={index} className="target-their-gun" title={gun.why}>
                  <WeaponGlyph weapon={gun.weapon} firing={gun.kind} />
                  <span className="target-their-dm">
                    {gun.dm >= 0 ? "+" : ""}
                    {gun.dm}
                  </span>
                </span>
              ))}
            </div>
          )}
        </li>
      ))}
    </ul>
    {allyToggle}
    </>
  );
}

export default TargetBoard;
