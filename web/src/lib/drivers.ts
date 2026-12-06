export type DriverId = "115";

export type DriverDescriptor = {
  id: DriverId;
  name: string;
  shortName: string;
  authLabel: string;
  summary: string;
  requiresGlobalConfig: boolean;
  capabilities: {
    events: boolean;
    offlineDownload: boolean;
    profile: boolean;
  };
};

export const DRIVERS: readonly DriverDescriptor[] = [
  {
    id: "115",
    name: "115 OpenAPI",
    shortName: "115",
    authLabel: "手机扫码（PKCE / 双凭据）",
    summary:
      "通过 115 官方开放平台接口提供目录扫描、302 直链播放、实时事件监听与云下载能力。",
    requiresGlobalConfig: true,
    capabilities: {
      events: true,
      offlineDownload: true,
      profile: true,
    },
  },
];

export function driverOf(kind?: string | null): DriverDescriptor {
  return DRIVERS.find((d) => d.id === kind) ?? DRIVERS[0];
}

export function supportsOfflineDownload(account: {
  driver_kind?: string | null;
}): boolean {
  return driverOf(account.driver_kind).capabilities.offlineDownload;
}
