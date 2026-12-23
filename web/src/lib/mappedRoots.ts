import type { Server } from "../api";

// Check the reverse suggestion against the proxy's longest container prefix.
export function mappedRoots(server: Server, root: string) {
  // Without mappings, discovery and prewarm compare the original path directly.
  if (!server.path_prefix_map.length) return [root];
  const trim = (path: string) => path.replace(/\/+$/, "");
  const under = (path: string, prefix: string) => path === prefix || path.startsWith(prefix + "/");
  const mappings = server.path_prefix_map.map(m => ({from:trim(m.container), to:trim(m.host)}))
    .sort((a,b) => b.from.length - a.from.length);
  const paths = new Set<string>();
  const output = trim(root);
  for (const {from,to} of mappings) {
    if (!under(output,to)) continue;
    const candidate = from + output.slice(to.length);
    const match = mappings.find(m => under(candidate,m.from));
    if (match && match.to + candidate.slice(match.from.length) === output)
      paths.add(candidate || "/");
  }
  return [...paths];
}
