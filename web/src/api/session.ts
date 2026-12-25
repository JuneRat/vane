import { ApiError } from "./client";

export type BrowserSession = { csrf_token: string; expires_at: string };

export let loginMode = "token";

async function request(method: string, headers: Record<string, string>, signal?: AbortSignal, body?: string) {
  const response = await fetch("/api/v1/session", {
    method, headers, body, signal: signal ? AbortSignal.any([signal, AbortSignal.timeout(10000)]) : AbortSignal.timeout(10000),
    credentials: "same-origin", cache: "no-store", redirect: "error",
  });
  if (!response.ok && response.status !== 401) {
    const value = await response.json().catch(() => null);
    throw new ApiError(response.status, value?.error?.message || "会话请求失败", value?.error?.code);
  }
  return response;
}

async function view(response: Response): Promise<BrowserSession> {
  const value = await response.json();
  if (typeof value?.csrf_token !== "string" || !/^[a-f0-9]{64}$/.test(value.csrf_token)
    || typeof value?.expires_at !== "string" || !Number.isFinite(Date.parse(value.expires_at))) {
    throw new ApiError(502, "浏览器会话响应无效，请重试");
  }
  return value;
}

export async function startSession(token: string): Promise<BrowserSession> {
  const response = await request("POST", { Authorization: "Bearer " + token, "X-Vane-Client": "browser" });
  if (response.status === 401) throw new ApiError(401, "管理员令牌无效，请重新输入");
  return view(response);
}

export async function restoreSession(signal?: AbortSignal): Promise<BrowserSession | undefined> {
  const response = await request("GET", { "X-Vane-Client": "browser" }, signal);
  const mode = response.headers.get("x-vane-login");
  loginMode = mode === "temporary" || mode === "managed" || mode === "password" ? mode : "token";
  return response.status === 401 ? undefined : view(response);
}

export async function passwordSession(password: string, temporary_password?: string) {
  const response = await request("PUT", {"Content-Type":"application/json", "X-Vane-Client":"browser"}, undefined, JSON.stringify({password,temporary_password}));
  if (response.status === 401) throw new ApiError(401, temporary_password ? "临时密码无效或已使用，请检查后刷新页面" : "管理密码无效，请重新输入");
  const session = await view(response);
  if (loginMode !== "managed") loginMode = "password";
  return session;
}

export async function endSession(session: BrowserSession): Promise<void> {
  await request("DELETE", { "X-Vane-CSRF": session.csrf_token });
}

export async function changePassword(
  session: BrowserSession,
  current_password: string,
  new_password: string,
): Promise<BrowserSession> {
  const response = await fetch("/api/v1/session/password", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Vane-CSRF": session.csrf_token,
      "X-Vane-Client": "browser",
    },
    body: JSON.stringify({ current_password, new_password }),
    signal: AbortSignal.timeout(10000),
    credentials: "same-origin",
    cache: "no-store",
    redirect: "error",
  });
  if (!response.ok) {
    const value = await response.json().catch(() => null);
    throw new ApiError(
      response.status,
      value?.error?.message || "修改密码失败",
      value?.error?.code,
    );
  }
  return view(response);
}

export const MIN_PASSWORD_CHARS = 8;
