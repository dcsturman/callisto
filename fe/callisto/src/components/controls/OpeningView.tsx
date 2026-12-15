import * as React from "react";
import { useAppSelector } from "state/hooks";
import { entitiesSelector } from "state/serverSlice";
import { AppMode } from "state/tutorialSlice";
import { currentView, goToView } from "lib/liveCamera";
import { setOpeningView } from "lib/serverManager";

/**
 * Where the camera starts when the scenario is opened. The builder frames the
 * shot by flying there and pressing Use Current View; at the table, Go returns
 * to it. Hidden at the table when the scenario has none.
 */
export function OpeningViewControl() {
  const entities = useAppSelector(entitiesSelector);
  const builder = useAppSelector((state) => state.tutorial.appMode === AppMode.ScenarioBuilder);
  const view = entities.metadata.camera;

  if (!builder && view == null) {
    return null;
  }

  const capture = () => {
    const now = currentView();
    if (now != null) {
      setOpeningView(now);
    }
  };

  return (
    <div className="side-view opening-view">
      <div
        className="side-view-label"
        title={
          builder
            ? "Where the camera starts when this scenario is opened. Fly to the shot you want, then Use Current View."
            : "Where this scenario's camera started"
        }>
        Opening view{builder && (view == null ? ": not set" : ": set")}
      </div>
      <div className="side-view-row">
        {builder && (
          <button type="button" className="control-input control-button blue-button" onClick={capture}>
            Use Current View
          </button>
        )}
        <button
          type="button"
          className="control-input control-button blue-button"
          disabled={view == null}
          onClick={() => view != null && goToView(view)}>
          Go
        </button>
        {builder && (
          <button
            type="button"
            className="control-input control-button blue-button"
            disabled={view == null}
            onClick={() => setOpeningView(null)}>
            Clear
          </button>
        )}
      </div>
    </div>
  );
}
