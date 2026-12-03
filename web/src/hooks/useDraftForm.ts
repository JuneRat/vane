import { useState } from "react";

// Ignore arriving snapshots while editing. After a save, retain the normalized
// response until a different server snapshot arrives; the old props are stale.
export function useDraftForm<T>(snapshot: T) {
  const observed = JSON.stringify(snapshot);
  const [state, setState] = useState({
    observed,
    value: snapshot,
    dirty: false,
  });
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
    set: (value: T) =>
      setState((previous) => ({ ...previous, value, dirty: true })),
    reset: (value: T) =>
      setState((previous) => ({ ...previous, value, dirty: false })),
  };
}
