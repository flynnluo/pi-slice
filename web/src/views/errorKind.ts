export type ClassifiedErrorKind =
  | "auth_expired"
  | "rate_limit"
  | "quota"
  | "network"
  | "other";

export interface ClassifiedNodeError {
  kind: ClassifiedErrorKind;
  badge: string | null;
  provider?: string;
  actionLabel?: string;
}

function extractProviderFromError(text: string): string | undefined {
  const m =
    text.match(/\bfor\s+([a-z0-9][a-z0-9._-]{1,48})/i) ??
    text.match(/\bprovider[:\s]+([a-z0-9][a-z0-9._-]{1,48})/i);
  if (!m) return undefined;
  const candidate = m[1].replace(/[.,:;!?]+$/, "").trim();
  return candidate.length > 0 ? candidate : undefined;
}

export function classifyNodeError(
  raw: string | null | undefined,
  model?: string | null,
): ClassifiedNodeError | null {
  const text = (raw ?? "").trim();
  if (!text) return null;
  const lower = text.toLowerCase();

  if (
    lower.includes("oauth refresh failed") ||
    lower.includes("sign-in is no longer valid") ||
    lower.includes("sign in again") ||
    lower.includes("invalid_grant") ||
    lower.includes("invalid api key") ||
    lower.includes("token expired") ||
    lower.includes("unauthorized") ||
    lower.includes("authentication failed") ||
    /\b401\b/.test(lower)
  ) {
    const provider =
      extractProviderFromError(text) ??
      (model && model.includes("/") ? model.split("/")[0]?.trim() : undefined);
    return {
      kind: "auth_expired",
      badge: "Auth expired",
      provider,
      actionLabel: provider ? "Sign in" : "Login",
    };
  }

  if (
    lower.includes("rate limit") ||
    lower.includes("too many requests") ||
    /\b429\b/.test(lower)
  ) {
    return {
      kind: "rate_limit",
      badge: "Rate limited",
      actionLabel: "Switch model",
    };
  }

  if (
    lower.includes("quota") ||
    lower.includes("insufficient") ||
    lower.includes("billing") ||
    lower.includes("credit")
  ) {
    return {
      kind: "quota",
      badge: "Quota exceeded",
      actionLabel: "Switch model",
    };
  }

  if (
    lower.includes("timed out") ||
    lower.includes("timeout") ||
    lower.includes("econnreset") ||
    lower.includes("econnrefused") ||
    lower.includes("fetch failed") ||
    lower.includes("enotfound") ||
    /\b(502|503|504)\b/.test(lower)
  ) {
    return {
      kind: "network",
      badge: "Network error",
    };
  }

  return {
    kind: "other",
    badge: null,
  };
}
