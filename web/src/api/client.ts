import { errors } from "../lib/labels";
import type { Call } from "./types";
import type { BrowserSession } from "./session";
const httpErrors: Record<number, string> = {
  401: "登录已失效，请重新登录",
  403: "没有权限执行此操作",
  404: "找不到请求的记录，请刷新列表",
  409: "内容已变化，请重新核对后操作",
  422: "输入格式不正确，请核对必填项和数值范围",
  429: "请求过于频繁，请稍后再试",
  502: "上游服务暂时不可用，请核对操作结果",
  503: "服务暂时不可用，请稍后检查状态",
  504: "上游响应超时，请先核对操作结果",
};

export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
    readonly code = "",
  ) {
    const title = Object.hasOwn(errors, code) ? errors[code] : "";
    const detail = typeof message === "string" && !/constraint|sqlstate|postgres|duplicate key|violates unique/i.test(message)
      ? message.trim() : "";
    super(title
      ? title + (detail && detail !== title && /[一-鿿]/.test(detail) ? " · " + detail : "")
      : detail || httpErrors[status] || `请求未完成（HTTP ${status}）`);

  }
}
export function client(
  credential: string | BrowserSession,
  signal?: AbortSignal,
  onUnauthorized?: () => void,
  idempotencyKey?: string,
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
      credentials: typeof credential === "string" ? "omit" : "same-origin",
      headers: {
        ...(typeof credential === "string"
          ? { Authorization: "Bearer " + credential }
          : { "X-Vane-CSRF": credential.csrf_token, "X-Vane-Client": "browser" }),
        ...(body === undefined ? {} : { "Content-Type": "application/json" }),
        ...(idempotencyKey === undefined ? {} : { "Idempotency-Key": idempotencyKey }),
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!response.ok) {
      if (
        response.status === 401 &&
        path.startsWith("/api/") &&
        !path.startsWith("/api/v1/library/requests")
      )
        onUnauthorized?.();
      const value = await response.json().catch(() => null);
      throw new ApiError(
        response.status,
        value?.error?.message || "",
        path.startsWith("/api/v1/library/requests") && response.status === 401
          ? "webhook_unauthorized"
          : value?.error?.code,
      );
    }
    return response.status === 204 ? (undefined as T) : response.json();
  };
}
