import type {
  Account,
  Call,
  Overview,
  Server,
  Task,
  Run,
  Pending,
} from "./types";
export const endpoints = (call: Call) => ({
  overview: (signal?: AbortSignal) =>
    call<Overview>("/api/v1/overview", "GET", undefined, signal),
  accounts: (signal?: AbortSignal) =>
    call<Account[]>("/api/v1/accounts", "GET", undefined, signal),
  account: (id: string, signal?: AbortSignal) =>
    call<Account>("/api/v1/accounts/" + id, "GET", undefined, signal),
  servers: (signal?: AbortSignal) =>
    call<Server[]>("/api/v1/media-servers", "GET", undefined, signal),
  server: (id: string, signal?: AbortSignal) =>
    call<Server>("/api/v1/media-servers/" + id, "GET", undefined, signal),
  tasks: (signal?: AbortSignal) =>
    call<Task[]>("/api/v1/sync-tasks", "GET", undefined, signal),
  task: (id: string, signal?: AbortSignal) =>
    call<Task>("/api/v1/sync-tasks/" + id, "GET", undefined, signal),
  run: (id: string, signal?: AbortSignal) =>
    call<Run>("/api/v1/sync-runs/" + id, "GET", undefined, signal),
  pending: (after?: string) =>
    call<Pending[]>(
      "/api/v1/pending-deletes?limit=200" + (after ? "&after=" + after : ""),
    ),
});
