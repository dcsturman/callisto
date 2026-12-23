import { useSyncExternalStore } from "react";
import { FontLoader, Font } from "three/examples/jsm/loaders/FontLoader";

let labelFont: Font | null = null;
const listeners = new Set<() => void>();

new FontLoader().load(
  "/assets/Orbitron_Regular.json",
  (font) => {
    labelFont = font;
    listeners.forEach((listener) => listener());
  },
  () => {},
  (error) => {
    console.log("Error loading Orbitron font: " + JSON.stringify(error));
  }
);

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};

/**
 * The font ships' names are drawn in, or null until it has loaded. A component
 * drawn before then is drawn again once it arrives.
 */
export function useLabelFont(): Font | null {
  return useSyncExternalStore(subscribe, () => labelFont);
}
