import * as React from "react";
import {useEffect, useMemo, useState} from "react";
import {Ship} from "lib/entities";
import {SectionTag} from "components/controls/SectionTag";
import {HologramState, MAX_DISGUISE_NAME, hologramState} from "lib/hologram";
import {setDisguise} from "lib/serverManager";
import {useAppSelector} from "state/hooks";
import {templatesSelector} from "state/serverSlice";

const CHIPS: Record<Exclude<HologramState, "off" | null>, string> = {
  starved: "No Power",
  running: "Running",
};

/**
 * What a ship's holographic hull makes her look like: the name and class that
 * everyone outside her side sees while it runs.
 *
 * The sensor operator's to set, once the engineer has switched the hologram on
 * at the power board. Nothing for a ship without one, or while it is off.
 */
export function HologramPanel(args: {ship: Ship}) {
  const templates = useAppSelector(templatesSelector);
  const state = hologramState(args.ship, templates);
  const {name: ship, disguise} = args.ship;
  const [name, setName] = useState(disguise?.name ?? "");
  const [design, setDesign] = useState(disguise?.design ?? "");

  // Another ship's console, or someone else aboard changed it: show theirs.
  useEffect(() => {
    setName(disguise?.name ?? "");
    setDesign(disguise?.design ?? "");
  }, [ship, disguise?.name, disguise?.design]);

  const designs = useMemo(
    () => Object.values(templates).sort((a, b) => a.name.localeCompare(b.name)),
    [templates]
  );

  if (state == null || state === "off") {
    return null;
  }

  const ready = name.trim() !== "" && design !== "";
  const changed = name.trim() !== (disguise?.name ?? "") || design !== (disguise?.design ?? "");
  const looks = disguise == null ? null : `${disguise.name} (${disguise.design})`;
  const status =
    state === "running"
      ? looks == null
        ? "Running, but with nothing picked others still see her as she is. Her stealth coating does nothing."
        : `Others see ${looks}. Her stealth coating does nothing while it runs.`
      : "Switched on, but short of Power: others see her as she is.";

  return (
    <form
      className="sensor-block hologram-panel"
      onSubmit={(event) => {
        event.preventDefault();
        if (ready && changed) {
          setDisguise(ship, {name: name.trim(), design});
        }
      }}>
      <div className="hologram-head">
        <SectionTag>Hologram</SectionTag>
        <span className={`hologram-chip hologram-chip-${state}`}>{CHIPS[state]}</span>
      </div>
      <p className="hologram-status">{status}</p>
      <label className="hologram-field">
        <span>Name</span>
        <input
          type="text"
          value={name}
          maxLength={MAX_DISGUISE_NAME}
          placeholder="Name to show"
          onChange={(event) => setName(event.target.value)}
        />
      </label>
      <label className="hologram-field">
        <span>Class</span>
        <select value={design} onChange={(event) => setDesign(event.target.value)}>
          <option value="" disabled>
            Class to show
          </option>
          {designs.map((other) => (
            <option key={other.name} value={other.name}>
              {`${other.name} (${other.displacement.toLocaleString()} t)`}
            </option>
          ))}
        </select>
      </label>
      <div className="hologram-buttons">
        <button type="submit" className="control-button" disabled={!ready || !changed}>
          Set
        </button>
        <button
          type="button"
          className="control-button"
          disabled={disguise == null}
          title="Show the ship as she is"
          onClick={() => setDisguise(ship, null)}>
          Clear
        </button>
      </div>
    </form>
  );
}

export default HologramPanel;
