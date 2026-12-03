import { errors } from "../lib/labels";
import type { Call } from "./types";
export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
    readonly code = "",
  ) {
    super(
      errors[code]
        ? `${errors[code]}${message ? " · " + message : ""}`
        : message,
    );
  }
}
export function client(
  token: string,
  signal?: AbortSignal,
  onUnauthorized?: () => void,
): Call {
  return async <T>(
    path: string,
    method = "GET",
    body?: unknown,
    requestSignal?: AbortSignal,
  ) => {
    const response = await fetch(path, {
      method,
      signal:
        signal && requestSignal
          ? AbortSignal.any([signal, requestSignal])
          : (requestSignal ?? signal),
      redirect: "error",
      cache: "no-store",
      headers: {
        Authorization: "Bearer " + token,
        ...(body === undefined ? {} : { "Content-Type": "application/json" }),
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!response.ok) {
      if (
        response.status === 401 &&
        path.startsWith("/api/") &&
        !path.startsWith("/api/v1/sync/trigger-path")
      )
        onUnauthorized?.();
      const value = await response.json().catch(() => null);
      throw new ApiError(
        response.status,
        value?.error?.message || "请求失败 " + response.status,
        path.startsWith("/api/v1/sync/trigger-path") && response.status === 401
          ? "webhook_unauthorized"
          : value?.error?.code,
      );
    }
    return response.status === 204 ? (undefined as T) : response.json();
  };
}
