import type { PlaybackFailure, PlaybackFailureStage } from "../api";

export const stages: Record<PlaybackFailureStage, { label: string; advice: string }> = {
  authorization: {
    label: "身份与权限",
    advice:
      "检查客户端登录状态、用户媒体库权限，以及反代是否保留认证头。上游校验异常时也需检查媒体服务器连接。",
  },
  routing: {
    label: "媒体服务器路由",
    advice: "检查请求 Host、监听端口与已启用媒体服务器的路由配置。",
  },
  scope: {
    label: "内部取源范围",
    advice:
      "在「设置 → NAS 地址 → 高级设置」检查内部取源范围。",
  },
  mapping: {
    label: "文件映射",
    advice:
      "核对 STRM 格式、网盘账号状态和媒体服务器返回的播放来源。",
  },
  quota: {
    label: "限流与配额",
    advice: "检查账号播放配额与冷却状态，等待恢复后再试，避免连续重复请求。",
  },
  upstream: {
    label: "上游请求",
    advice: "检查媒体服务器连接、115 账号授权和相关服务日志。",
  },
  response: {
    label: "直链响应",
    advice: "检查直链响应及域名改写配置，保留现有 URL 校验与权限保护。",
  },
  unknown: {
    label: "未分类",
    advice: "查看相关日志和部署自检，进一步确认失败阶段。",
  },
};

export const reasons: Record<string, string> = {
  missing_token: "播放请求缺少有效用户凭据",
  invalid_token: "播放用户凭据无法验证",
  authorization_lookup: "用户权限校验未通过或无法完成",
  policy_user_lookup: "无法确认分流规则使用的媒体用户",
  unknown_server: "没有匹配到可用媒体服务器",
  resolver_scope: "内部解析来源或范围未通过校验",
  invalid_path: "播放路径无效",
  file_not_found: "网盘账号或播放来源不可用",
  ambiguous_file: "同一 UID 对应多个账号",
  link_rate_limited: "取链受到限流或冷却限制",
  resolver_upstream: "取链上游请求未完成",
  invalid_redirect: "直链响应未通过验证",
  invalid_rewrite: "直链改写结果未通过验证",
  internal_resolve: "内部取链请求失败",
  unmanaged_source: "非托管媒体回源失败",
  streaming_manifest: "播放清单回源失败",
  progressive_transcode: "转码回源失败",
  head_passthrough: "HEAD 回源失败",
  playback_policy: "播放策略回源失败",
};

export function playbackAdvice(row: PlaybackFailure) {
  switch (row.reason) {
    case "resolver_scope":
      return "在「设置 → NAS 地址 → 高级设置」核对内部取源范围。多台服务器共用同一设置，请使用内网直连。";
    case "authorization_lookup":
      return "先确认客户端已登录且用户能访问该媒体库，再测试服务器连接。若测连返回 401，请核对上游地址和 API Key。";
    case "missing_token":
      return "请在客户端重新登录。若经过反向代理，请检查认证头是否保留。";
    default:
      return (stages[row.stage] ?? stages.unknown).advice;
  }
}
