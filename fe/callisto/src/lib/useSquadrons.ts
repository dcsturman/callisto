import { useAppSelector } from "state/hooks";

/**
 * Whether to show squadrons: the View panel's switch, except that a squadron
 * commander always sees theirs, since it is the seat they are in.
 */
export function useSquadronsShown(): boolean {
  const shown = useAppSelector((state) => state.ui.squadrons);
  const commanding = useAppSelector((state) => state.user.squadron != null);
  return shown || commanding;
}
