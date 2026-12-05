import { useState } from "react";
import { useUnsavedChanges } from "./useUnsavedChanges";

// Ignore arriving snapshots while editing. After a save, retain the normalized
// response until a different server snapshot arrives; the old props are stale.
export function useDraftForm<T>(snapshot: T) {
  const observed = JSON.stringify(snapshot);
  const [state, setState] = useState({
    observed,
    value: snapshot,
    dirty: false,
  });
  const guard = useUnsavedChanges(state.dirty);
  if (observed !== state.observed) {
    setState({
      ...state,
      observed,
      ...(!state.dirty ? { value: snapshot } : {}),
    });
  }
  return {
    value: state.value,
    dirty: state.dirty,
    set: (value: T) => {
      guard.current = true;
      setState((previous) => ({ ...previous, value, dirty: true }));
    },
    reset: (value: T) => {
      // Saving and navigating may happen before React commits the next render.
      guard.current = false;
      setState((previous) => ({ ...previous, value, dirty: false }));
    },
  };
}
