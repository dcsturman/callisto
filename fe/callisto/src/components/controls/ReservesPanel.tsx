import * as React from "react";
import { useAppSelector } from "state/hooks";
import { entitiesSelector } from "state/serverSlice";
import { releaseReserve } from "lib/serverManager";
import { moveCameraTo } from "lib/camera";
import { POSITION_SCALE } from "lib/universal";

/**
 * The ships the referee is holding back, each with Release to bring her into
 * play at once, where she was put and moving as she was. Only a referee is
 * sent reserves, so for anyone else this draws nothing.
 */
export function ReservesPanel() {
  const entities = useAppSelector(entitiesSelector);
  const cameraQuaternion = useAppSelector((state) => state.ui.cameraQuaternion);
  const reserves = entities.reserves ?? [];

  if (reserves.length === 0) {
    return null;
  }

  return (
    <div className="reserves-panel" data-tutorial="reserves-panel">
      <h2 className="reserves-title">Reserves</h2>
      <p className="reserves-hint">Out of play and unseen by the players until you release them.</p>
      <ul className="reserves-list">
        {reserves.map((ship) => (
          <li key={ship.name} className="reserves-row">
            <span className="reserves-name" title={`${ship.design}${ship.team ? `, ${ship.team}` : ""}`}>
              {ship.name}
            </span>
            <span className="reserves-where">
              {ship.position.map((metres) => Math.round(metres / POSITION_SCALE).toLocaleString()).join(", ")} km
            </span>
            <button
              type="button"
              className="control-input control-button blue-button"
              title={`Look at where ${ship.name} will appear`}
              onClick={() => moveCameraTo(cameraQuaternion, ship.position)}>
              Look
            </button>
            <button
              type="button"
              className="control-input control-button blue-button"
              title={`Bring ${ship.name} into play now`}
              onClick={() => releaseReserve(ship.name)}>
              Release
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}
