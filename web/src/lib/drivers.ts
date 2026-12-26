import type { Account, RegisteredDriver } from "../api";

// Only presentation and login UI are local. The server supplies every operation.
export const open115 = {
  id: "115",
  name: "115 OpenAPI",
  shortName: "115",
  authLabel: "手机扫码",
  summary: "通过 115 开放平台授权，多个账号可共用一个 App ID。",
};

const registry = new Map([[open115.id, open115]]);

export function loginDrivers(catalog: RegisteredDriver[] = []) {
  return catalog.map(driverOf).filter(driver => driver.capabilities.deviceLogin);
}

const unsupported = {
  id: "", name: "未知驱动", shortName: "未知驱动", authLabel: "暂不支持登录",
};

export function driverOf(account?: RegisteredDriver) {
  const known = account && registry.get(account.driver_kind);
  const flags = known ? account?.capabilities : undefined;
  return {
    ...(known ?? unsupported),
    capabilities: {
      sync: flags?.sync === true,
      incremental: flags?.incremental === true,
      profile: flags?.profile === true,
      deviceLogin: flags?.device_login === true,
      combinedLogin: flags?.combined_login === true,
      events: flags?.events === true,
      offlineDownload: flags?.offline_download === true,
      organizer: flags?.organizer === true,
    },
  };
}

export const supportsOfflineDownload = (a: Account) => driverOf(a).capabilities.offlineDownload;
export const supportsSync = (a: Account) => driverOf(a).capabilities.sync;
export const supportsOrganizer = (a: Account) => driverOf(a).capabilities.organizer;

export function eventLogin(status: Account["events"]) {
  if (status?.issue_code === "AUTH_REQUIRED") return {label:"需重新授权", tone:"warn", expired:true} as const;
  if (!status?.configured) return {label:"未授权", tone:"neutral", expired:false} as const;
  return status.enabled
    ? {label:"已启用", tone:"good", expired:false} as const
    : {label:"已暂停", tone:"warn", expired:false} as const;
}
