import { useSyncExternalStore } from "react";
import { confirmDiscard, hasUnsavedChanges } from "../hooks/useUnsavedChanges";
export function parseRoute(hash = location.hash) {
  const [path, query = ""] = hash.replace(/^#\/?/, "").split("?");
  const [page = "overview", id, section] = (path || "overview")
    .split("/")
    .map(decodeURIComponent);
  return { page, id, section, query: new URLSearchParams(query), key: hash };
}
export function href(path: string, params: Record<string, string> = {}) {
  const q = new URLSearchParams(Object.entries(params).filter(([, v]) => v));
  return "#/" + path + (q.size ? "?" + q : "");
}
export function navigate(path: string, params: Record<string, string> = {}) {
  void requestNavigation(href(path, params));
}

// Share one accepted route across the shell and pages. Keep the editor mounted
// until the decision and any browser traversal needed to apply it have settled.
type Position = { hash: string; index: number | null; epoch: number };
const session = Math.random().toString(36).slice(2);
let epoch = 0;
let route = parseRoute();
let index = 0;
let navigation: object | null = null;
let restoring: { target: Position; finish: (reached: boolean) => void } | null = null;
const listeners = new Set<() => void>();

function currentIndex() {
  const position = history.state?.vaneHistory;
  return position?.session === session && position.epoch === epoch &&
    Number.isSafeInteger(position.index) ? position.index as number : null;
}
function state(nextIndex: number) {
  return { ...history.state, vaneHistory: { session, epoch, index: nextIndex } };
}
function restoreInPlace(hash: string) {
  // An unmarked entry has no trustworthy direction or distance. Restore its
  // URL in place and start a new index scope instead of guessing history.go().
  epoch++;
  index = 0;
  history.replaceState(state(index), "", location.pathname + location.search + hash);
}
function publish() {
  const nextIndex = currentIndex();
  if (nextIndex === null) restoreInPlace(location.hash);
  else index = nextIndex;
  route = parseRoute();
  listeners.forEach((listener) => listener());
}
function matches(target: Position) {
  return location.hash === target.hash && epoch === target.epoch &&
    currentIndex() === target.index;
}
function moveTo(target: Position): Promise<boolean> {
  if (matches(target)) return Promise.resolve(true);
  const from = currentIndex();
  if (from === null || target.index === null || target.epoch !== epoch || from === target.index) {
    restoreInPlace(target.hash);
    return Promise.resolve(true);
  }
  const delta = target.index - from;
  return new Promise((resolve) => {
    const movement = {
      target,
      finish: (reached: boolean) => {
        if (restoring !== movement) return;
        clearTimeout(timer);
        restoring = null;
        if (!listeners.size) { resolve(false); return; }
        if (!reached) restoreInPlace(target.hash);
        resolve(true);
      },
    };
    // A missing traversal event must never leave the navigation lock latched.
    const timer = setTimeout(() => movement.finish(false), 1000);
    restoring = movement;
    history.go(delta);
  });
}
async function requestNavigation(hash: string) {
  if (navigation || hash === route.key) return;
  const operation = {};
  navigation = operation;
  const source = { hash: route.key, index, epoch };
  try {
    const approved = await confirmDiscard();
    if (navigation !== operation || !listeners.size) return;
    // Browser back/forward may have moved while the modal was open. Restore
    // from the actual current entry before cancelling or creating a new one.
    if (!await moveTo(source) || navigation !== operation || !approved) return;
    history.pushState(state(index + 1), "", hash);
    publish();
  } finally {
    if (navigation === operation) navigation = null;
  }
}
async function changed() {
  if (restoring) { restoring.finish(matches(restoring.target)); return; }
  // The pending decision retains its original destination. Additional browser
  // movements are reconciled from their final position by moveTo(), not lost.
  if (navigation) return;
  const hash = location.hash;
  if (hash === route.key || !hasUnsavedChanges()) { publish(); return; }
  const operation = {};
  navigation = operation;
  const source = { hash: route.key, index, epoch };
  const destination = { hash, index: currentIndex(), epoch };
  try {
    const approved = await confirmDiscard();
    if (navigation !== operation || !listeners.size) return;
    if (await moveTo(approved ? destination : source) && navigation === operation && approved)
      publish();
  } finally {
    if (navigation === operation) navigation = null;
  }
}
function clicked(event: MouseEvent) {
  if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
  const link = event.target instanceof Element ? event.target.closest("a") : null;
  if (!link?.href || link.hasAttribute("download") || (link.target && link.target !== "_self")) return;
  const url = new URL(link.href);
  if (url.origin !== location.origin || url.pathname !== location.pathname || url.search !== location.search || !url.hash.startsWith("#/")) return;
  event.preventDefault();
  void requestNavigation(url.hash);
}
function beforeUnload(event: BeforeUnloadEvent) {
  if (hasUnsavedChanges()) {
    event.preventDefault();
    event.returnValue = "";
  }
}
function subscribe(listener: () => void) {
  if (!listeners.size) {
    const nextIndex = currentIndex();
    if (nextIndex === null) restoreInPlace(location.hash);
    else index = nextIndex;
    addEventListener("popstate", changed);
    addEventListener("hashchange", changed);
    addEventListener("beforeunload", beforeUnload);
    document.addEventListener("click", clicked);
  }
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (!listeners.size) {
      navigation = null;
      restoring?.finish(false);
      removeEventListener("popstate", changed);
      removeEventListener("hashchange", changed);
      removeEventListener("beforeunload", beforeUnload);
      document.removeEventListener("click", clicked);
    }
  };
}
function getRoute() {
  // Hash links may also change while the login screen is mounted.
  if (!listeners.size && route.key !== location.hash) route = parseRoute();
  return route;
}
export function useRoute() {
  return useSyncExternalStore(subscribe, getRoute);
}
