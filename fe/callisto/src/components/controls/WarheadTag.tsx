import * as React from "react";

import {Warhead, warheadLabel} from "lib/warheads";

/** The type of a salvo in flight, outlined in red when it is nuclear. */
export function WarheadTag(args: {warhead: Warhead}) {
  return (
    <span className={args.warhead === "Nuclear" ? "warhead-type warhead-nuclear" : "warhead-type"}>
      {warheadLabel(args.warhead)}
    </span>
  );
}
