import { useEffect, useState } from "react";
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
  location.hash = href(path, params);
}
export function useRoute() {
  const [route, setRoute] = useState(parseRoute);
  useEffect(() => {
    const change = () => setRoute(parseRoute());
    addEventListener("hashchange", change);
    return () => removeEventListener("hashchange", change);
  }, []);
  return route;
}
