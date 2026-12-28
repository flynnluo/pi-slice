import type { JSX } from "preact";
import { useRef } from "preact/hooks";
import type { LiveActivityKind, NodeStatus, ProviderBrand } from "./types";

let svgGradCounter = 0;
function useSvgId(prefix: string): string {
  const ref = useRef<string | null>(null);
  if (!ref.current) {
    svgGradCounter += 1;
    ref.current = `${prefix}-${svgGradCounter}`;
  }
  return ref.current;
}

export interface IconProps {
  size?: number;
  className?: string;
}

export type LedTone =
  | "streaming"
  | "thinking"
  | "idle"
  | "compacting"
  | "aborted"
  | "error"
  | "hibernated";

/**
 * Maps node status + live activity kind to the locked 5-color semantic LED tone:
 * - Yellow breathing (`thinking`): spawning / thinking / tool / bash / peer
 * - Green ripple (`streaming`): actively streaming assistant output
 * - Green steady (`idle`): settled cleanly & ready
 * - Orange (`compacting` / `aborted`): context compaction or aborted run
 * - Red (`error`): error / failed run
 * - Slate (`hibernated`): process reclaimed to save memory
 */
export function resolveLedTone(
  status: NodeStatus,
  activityKind?: LiveActivityKind | null,
): LedTone {
  switch (status) {
    case "spawning":
      return "thinking";
    case "running":
      return activityKind === "streaming" ? "streaming" : "thinking";
    case "compacting":
      return "compacting";
    case "idle":
      return "idle";
    case "aborted":
      return "aborted";
    case "error":
      return "error";
    case "hibernated":
      return "hibernated";
  }
}

export function ledToneLabel(tone: LedTone): string {
  switch (tone) {
    case "streaming":
      return "Streaming response";
    case "thinking":
      return "Thinking / running tools";
    case "idle":
      return "Ready";
    case "compacting":
      return "Compacting context";
    case "aborted":
      return "Aborted";
    case "error":
      return "Error";
    case "hibernated":
      return "Sleeping (hibernated)";
  }
}

export interface StatusLedProps {
  status: NodeStatus;
  activityKind?: LiveActivityKind | null;
  size?: "sm" | "md";
  className?: string;
}

export function StatusLed({
  status,
  activityKind,
  size = "md",
  className,
}: StatusLedProps): JSX.Element {
  const tone = resolveLedTone(status, activityKind);
  const label = ledToneLabel(tone);
  return (
    <span
      class={`pi-led pi-led-${size} is-${tone}${className ? ` ${className}` : ""}`}
      title={label}
      aria-label={label}
    />
  );
}

/** Semantic status optic color shared across hub halo, Bezier beams, and child reception bloom. */
export function statusOpticColor(
  status: NodeStatus,
  activityKind?: string | null,
): string {
  if (status === "error") return "var(--led-red)";
  if (status === "aborted" || status === "compacting") return "var(--led-orange)";
  if (status === "running" && activityKind === "streaming") return "var(--led-green)";
  if (
    status === "running" &&
    (activityKind === "tool" || activityKind === "bash" || activityKind === "peer")
  ) {
    return "#38BDF8";
  }
  if (status === "spawning" || status === "running") return "var(--led-yellow)";
  return "var(--led-slate)";
}

export function brandColorVar(brand: ProviderBrand): string {
  switch (brand) {
    case "openai":
      return "var(--brand-openai)";
    case "gemini":
      return "var(--brand-gemini)";
    case "claude":
      return "var(--brand-claude)";
    case "deepseek":
      return "var(--brand-deepseek)";
    case "qwen":
      return "var(--brand-qwen)";
    case "kimi":
      return "var(--brand-kimi)";
    case "grok":
      return "var(--brand-grok)";
    case "meta":
      return "var(--brand-meta)";
    case "xiaomi":
      return "var(--brand-xiaomi)";
    case "glm":
      return "var(--brand-glm)";
    case "minimax":
      return "var(--brand-minimax)";
    case "mistral":
      return "var(--brand-mistral)";
    case "other":
    default:
      return "var(--brand-other)";
  }
}

export function brandDisplayName(brand: ProviderBrand): string {
  switch (brand) {
    case "openai":
      return "OpenAI";
    case "gemini":
      return "Gemini";
    case "claude":
      return "Claude";
    case "deepseek":
      return "DeepSeek";
    case "qwen":
      return "Qwen";
    case "kimi":
      return "Kimi";
    case "grok":
      return "Grok";
    case "meta":
      return "Meta";
    case "xiaomi":
      return "MiMo";
    case "glm":
      return "GLM";
    case "minimax":
      return "MiniMax";
    case "mistral":
      return "Mistral";
    case "other":
    default:
      return "Model";
  }
}

/** Official Pi Slice multi-tone emblem matching plugin/assets/logo.svg (tightened viewBox for optical balance) */
export function PiMark({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="125 125 550 550"
      width={size}
      height={size}
      class={className}
      aria-hidden="true"
    >
      <path fill="#F09082" d="M165.29 165.29H517.36V400H400V282.65H165.29Z" />
      <path
        fill="#4D9ABF"
        d="M165.29 282.65H282.65V400H400V517.36H282.65V634.72H165.29Z"
      />
      <path fill="#F1BE58" d="M517.36 400H634.72V634.72H517.36Z" />
    </svg>
  );
}

/** Official Google Antigravity multicolor glowing arch emblem (compact clipPath gradients) */
export function AntigravityHubIcon({ size = 16, className }: IconProps): JSX.Element {
  const clipId = useSvgId("agy-c");
  const gGreen = useSvgId("agy-g");
  const gYellow = useSvgId("agy-y");
  const gRed = useSvgId("agy-r");
  const gBlue = useSvgId("agy-b");
  const archPath =
    "M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z";
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <defs>
        <clipPath id={clipId}>
          <path d={archPath} />
        </clipPath>
        <radialGradient id={gGreen} cx="0.5" cy="0.5" r="0.5">
          <stop offset="0%" stop-color="#00B95C" />
          <stop offset="100%" stop-color="#00B95C" stop-opacity="0" />
        </radialGradient>
        <radialGradient id={gYellow} cx="0.5" cy="0.5" r="0.5">
          <stop offset="0%" stop-color="#FFE432" />
          <stop offset="45%" stop-color="#FBBC04" stop-opacity="0.85" />
          <stop offset="100%" stop-color="#FBBC04" stop-opacity="0" />
        </radialGradient>
        <radialGradient id={gRed} cx="0.5" cy="0.5" r="0.5">
          <stop offset="0%" stop-color="#FC413D" />
          <stop offset="100%" stop-color="#FC413D" stop-opacity="0" />
        </radialGradient>
        <radialGradient id={gBlue} cx="0.5" cy="0.5" r="0.5">
          <stop offset="0%" stop-color="#749BFF" />
          <stop offset="100%" stop-color="#749BFF" stop-opacity="0" />
        </radialGradient>
      </defs>
      <path d={archPath} fill="#3186FF" />
      <g clip-path={`url(#${clipId})`}>
        <circle cx="3" cy="10" r="10" fill={`url(#${gGreen})`} />
        <circle cx="9" cy="3" r="9.5" fill={`url(#${gYellow})`} />
        <circle cx="19" cy="6" r="10" fill={`url(#${gRed})`} />
        <circle cx="21" cy="14" r="7.5" fill={`url(#${gBlue})`} />
      </g>
    </svg>
  );
}

/** Direct user-initiated standalone pi session hub emblem (3-color PiMark) */
export function DirectHubIcon({ size = 16, className }: IconProps): JSX.Element {
  return <PiMark size={size} className={className} />;
}

// ============================================================================
// Official True-Color Frameless Brand Icons (all 13 ProviderBrand variants)
// ============================================================================

/** Saturated 4-color Google Gemini sparkle matching native Antigravity model picker */
export function GeminiIcon({ size = 16, className }: IconProps): JSX.Element {
  const clipId = useSvgId("gem-c");
  const gTop = useSvgId("gem-t");
  const gLeft = useSvgId("gem-l");
  const gBot = useSvgId("gem-b");
  const gRight = useSvgId("gem-r");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      class={className}
      aria-hidden="true"
    >
      <defs>
        <clipPath id={clipId}>
          <path d="M12 1.2C12.5 7.4 16.6 11.5 22.8 12C16.6 12.5 12.5 16.6 12 22.8C11.5 16.6 7.4 12.5 1.2 12C7.4 11.5 11.5 7.4 12 1.2Z" />
        </clipPath>
        <radialGradient id={gTop} cx="12" cy="1.8" r="11.5" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#EA4335" />
          <stop offset="52%" stop-color="#EA4335" stop-opacity="0.88" />
          <stop offset="100%" stop-color="#EA4335" stop-opacity="0" />
        </radialGradient>
        <radialGradient id={gLeft} cx="1.8" cy="12" r="12" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#FBBC05" />
          <stop offset="50%" stop-color="#FBBC05" stop-opacity="0.92" />
          <stop offset="100%" stop-color="#FBBC05" stop-opacity="0" />
        </radialGradient>
        <radialGradient id={gBot} cx="12" cy="22.2" r="11.5" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#34A853" />
          <stop offset="50%" stop-color="#34A853" stop-opacity="0.9" />
          <stop offset="100%" stop-color="#34A853" stop-opacity="0" />
        </radialGradient>
        <radialGradient id={gRight} cx="22.2" cy="12" r="11.5" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#4285F4" />
          <stop offset="58%" stop-color="#4285F4" stop-opacity="0.9" />
          <stop offset="100%" stop-color="#4285F4" stop-opacity="0" />
        </radialGradient>
      </defs>
      <g clip-path={`url(#${clipId})`}>
        <rect x="0" y="0" width="24" height="24" fill="#3B82F6" />
        <rect x="0" y="0" width="24" height="14" fill={`url(#${gTop})`} />
        <rect x="0" y="2" width="14" height="20" fill={`url(#${gLeft})`} />
        <rect x="0" y="10" width="24" height="14" fill={`url(#${gBot})`} />
        <rect x="10" y="2" width="14" height="20" fill={`url(#${gRight})`} />
      </g>
    </svg>
  );
}

/** Crisp 6-petal interwoven OpenAI blossom in vivid emerald */
export function OpenAiIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("oai-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="3" y1="3" x2="21" y2="21" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#19C37D" />
          <stop offset="100%" stop-color="#10A37F" />
        </linearGradient>
      </defs>
      <g stroke={`url(#${gradId})`} stroke-width="1.75" stroke-linejoin="round" stroke-linecap="round">
        <path d="M12 2.4a4.2 4.2 0 0 1 3.9 2.7A4.2 4.2 0 0 1 20.6 9.3a4.2 4.2 0 0 1-.8 4.6 4.2 4.2 0 0 1-1.9 5.5 4.2 4.2 0 0 1-4.6.8 4.2 4.2 0 0 1-5.5 1.1 4.2 4.2 0 0 1-3.1-3.9 4.2 4.2 0 0 1-1.3-4.6 4.2 4.2 0 0 1 .8-4.6 4.2 4.2 0 0 1 2.7-4.7A4.2 4.2 0 0 1 12 2.4Z" />
        <polygon points="12 8.2 15.3 10.1 15.3 13.9 12 15.8 8.7 13.9 8.7 10.1" />
        <path d="M12 8.2V2.6M15.3 10.1l4.9-2.8M15.3 13.9l4.9 2.8M12 15.8v5.6M8.7 13.9l-4.9 2.8M8.7 10.1L3.8 7.3" />
      </g>
    </svg>
  );
}

/** Organic Anthropic Claude multi-ray starburst in terracotta */
export function ClaudeIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("cld-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="3" y1="3" x2="21" y2="21" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#F29B74" />
          <stop offset="100%" stop-color="#D97757" />
        </linearGradient>
      </defs>
      <path
        d="M12 2.2v6.6M12 15.2v6.6M2.2 12h6.6M15.2 12h6.6M4.9 4.9l4.7 4.7M14.4 14.4l4.7 4.7M19.1 4.9l-4.7 4.7M9.6 14.4l-4.7 4.7M7.8 3.2l2.6 5.8M13.6 15l2.6 5.8M20.8 7.8L15 10.4M9 13.6l-5.8 2.6"
        stroke={`url(#${gradId})`}
        stroke-width="2"
        stroke-linecap="round"
      />
      <circle cx="12" cy="12" r="2.2" fill={`url(#${gradId})`} />
    </svg>
  );
}

/** Vivid royal-blue DeepSeek whale emblem */
export function DeepSeekIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("ds-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="2" y1="5" x2="22" y2="19" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#5B7CFA" />
          <stop offset="100%" stop-color="#3B5BFF" />
        </linearGradient>
      </defs>
      <path
        d="M5.4 13.9C5.4 8.5 9.2 5.2 14.3 5.9C18.1 6.5 20.6 9.3 20.8 13C20.9 16.2 18.2 18.6 14.1 18.6H9.2C6.9 18.6 5.4 16.6 5.4 13.9Z"
        fill={`url(#${gradId})`}
      />
      <path d="M5.8 13.8L2.2 9.8C4 9.8 5.6 10.7 6.4 12" fill={`url(#${gradId})`} />
      <path d="M13.2 5.9C13.8 4.4 14.8 3.6 16.1 3.5" stroke="#5B7CFA" stroke-width="1.6" stroke-linecap="round" />
      <circle cx="16" cy="11.2" r="1.4" fill="#FFFFFF" />
      <path
        d="M9.6 14.8C11.4 15.7 13.5 15.7 15.3 14.8"
        stroke="#FFFFFF"
        stroke-width="1.4"
        stroke-linecap="round"
        stroke-opacity="0.9"
      />
    </svg>
  );
}

/** Qwen indigo-violet hexagonal mark */
export function QwenIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("qwn-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="4" y1="3" x2="20" y2="21" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#6E66FF" />
          <stop offset="100%" stop-color="#A855F7" />
        </linearGradient>
      </defs>
      <polygon
        points="12 2.4 20.3 7.2 20.3 16.8 12 21.6 3.7 16.8 3.7 7.2"
        fill={`url(#${gradId})`}
        fill-opacity="0.22"
        stroke={`url(#${gradId})`}
        stroke-width="1.85"
        stroke-linejoin="round"
      />
      <circle cx="12" cy="12" r="3.5" stroke={`url(#${gradId})`} stroke-width="1.9" />
      <line x1="14.5" y1="14.5" x2="18.9" y2="18.9" stroke={`url(#${gradId})`} stroke-width="2" stroke-linecap="round" />
    </svg>
  );
}

/** Kimi cyan-sky spark K emblem */
export function KimiIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("kmi-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="4" y1="4" x2="20" y2="20" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#38BDF8" />
          <stop offset="100%" stop-color="#06B6D4" />
        </linearGradient>
      </defs>
      <path d="M6.2 4.6v14.8M15.8 5L7.6 12l8.4 7" stroke={`url(#${gradId})`} stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" />
      <circle cx="18.4" cy="6.2" r="2.2" fill="#38BDF8" />
    </svg>
  );
}

/** Grok high-contrast monochrome slash ring */
export function GrokIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M18.6 9.8A7 7 0 1 1 14.2 5.4" />
      <line x1="4.4" y1="19.6" x2="19.6" y2="4.4" />
    </svg>
  );
}

/** Meta Llama vibrant blue-indigo infinity mark */
export function MetaLlamaIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("mta-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="3" y1="7" x2="21" y2="17" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#0081FB" />
          <stop offset="100%" stop-color="#6366F1" />
        </linearGradient>
      </defs>
      <path
        d="M3.4 12.2C3.4 8.9 5.4 6.6 7.8 6.6C9.9 6.6 11 8.3 12 10.6C13 8.3 14.1 6.6 16.2 6.6C18.6 6.6 20.6 8.9 20.6 12.2C20.6 15.3 18.7 17.4 16.4 17.4C14.3 17.4 13.1 15.8 12 13.4C10.9 15.8 9.7 17.4 7.6 17.4C5.3 17.4 3.4 15.3 3.4 12.2Z"
        stroke={`url(#${gradId})`}
        stroke-width="2.1"
        stroke-linecap="round"
        stroke-linejoin="round"
      />
    </svg>
  );
}

/** Xiaomi MiMo vivid orange rounded squircle emblem */
export function XiaomiIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("mi-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="3" y1="3" x2="21" y2="21" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#FF8A33" />
          <stop offset="100%" stop-color="#FF5500" />
        </linearGradient>
      </defs>
      <rect x="2.5" y="2.5" width="19" height="19" rx="5.5" fill={`url(#${gradId})`} />
      <path
        d="M6.8 16.5V9.2h4.1c1.6 0 2.6 1 2.6 2.6v4.7h-2v-4.3c0-.7-.4-1.1-1.1-1.1H8.8v5.4h-2Z"
        fill="#FFFFFF"
      />
      <rect x="15.3" y="9.2" width="2" height="7.3" rx="0.4" fill="#FFFFFF" />
      <rect x="9.6" y="12.5" width="1.8" height="4" rx="0.3" fill="#FFFFFF" />
    </svg>
  );
}

/** Zhipu GLM vivid cyan-indigo prism mark */
export function GlmIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("glm-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="3" y1="3" x2="21" y2="21" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#38BDF8" />
          <stop offset="100%" stop-color="#2563EB" />
        </linearGradient>
      </defs>
      <polygon
        points="12 2.5 21 12 12 21.5 3 12"
        fill={`url(#${gradId})`}
        fill-opacity="0.22"
        stroke={`url(#${gradId})`}
        stroke-width="1.85"
        stroke-linejoin="round"
      />
      <path d="M8.5 9.2h7l-7 5.6h7" stroke={`url(#${gradId})`} stroke-width="2" stroke-linecap="round" stroke-linejoin="round" />
    </svg>
  );
}

/** MiniMax vibrant coral-rose dual-wave spark */
export function MinimaxIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("mm-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="2" y1="6" x2="22" y2="18" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#FB7185" />
          <stop offset="100%" stop-color="#E11D48" />
        </linearGradient>
      </defs>
      <path d="M4 16V9.5a2.5 2.5 0 0 1 5 0V16M9 11.5a2.5 2.5 0 0 1 5 0V16M14 9.5a2.5 2.5 0 0 1 5 0V16" stroke={`url(#${gradId})`} stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" />
      <circle cx="20.2" cy="7.2" r="1.8" fill="#FB7185" />
    </svg>
  );
}

/** Mistral vivid stepped gold-to-orange M bars */
export function MistralIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <rect x="3" y="4" width="3.6" height="3.4" fill="#FFD800" />
      <rect x="17.4" y="4" width="3.6" height="3.4" fill="#FFD800" />
      <rect x="3" y="7.4" width="7.2" height="3.4" fill="#FFAF00" />
      <rect x="13.8" y="7.4" width="7.2" height="3.4" fill="#FFAF00" />
      <rect x="3" y="10.8" width="18" height="3.4" fill="#FF8205" />
      <rect x="3" y="14.2" width="3.6" height="3.4" fill="#FA500F" />
      <rect x="10.2" y="14.2" width="3.6" height="3.4" fill="#FA500F" />
      <rect x="17.4" y="14.2" width="3.6" height="3.4" fill="#FA500F" />
      <rect x="3" y="17.6" width="5.4" height="3" fill="#E10500" />
      <rect x="15.6" y="17.6" width="5.4" height="3" fill="#E10500" />
    </svg>
  );
}

export function GenericModelIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <polygon points="12 3.2 20.2 12 12 20.8 3.8 12" />
      <circle cx="12" cy="12" r="2.2" fill="currentColor" stroke="none" />
    </svg>
  );
}

export interface BrandIconProps extends IconProps {
  brand: ProviderBrand;
  colored?: boolean;
}

export function BrandIcon({
  brand,
  size = 16,
  className,
  colored = true,
}: BrandIconProps): JSX.Element {
  const style = colored ? { color: brandColorVar(brand) } : undefined;
  const wrapClass = className ? `brand-icon ${className}` : "brand-icon";

  let glyph: JSX.Element;
  switch (brand) {
    case "openai":
      glyph = <OpenAiIcon size={size} />;
      break;
    case "gemini":
      glyph = <GeminiIcon size={size} />;
      break;
    case "claude":
      glyph = <ClaudeIcon size={size} />;
      break;
    case "deepseek":
      glyph = <DeepSeekIcon size={size} />;
      break;
    case "qwen":
      glyph = <QwenIcon size={size} />;
      break;
    case "kimi":
      glyph = <KimiIcon size={size} />;
      break;
    case "grok":
      glyph = <GrokIcon size={size} />;
      break;
    case "meta":
      glyph = <MetaLlamaIcon size={size} />;
      break;
    case "xiaomi":
      glyph = <XiaomiIcon size={size} />;
      break;
    case "glm":
      glyph = <GlmIcon size={size} />;
      break;
    case "minimax":
      glyph = <MinimaxIcon size={size} />;
      break;
    case "mistral":
      glyph = <MistralIcon size={size} />;
      break;
    case "other":
    default:
      glyph = <GenericModelIcon size={size} />;
      break;
  }

  return (
    <span
      class={wrapClass}
      style={style}
      aria-hidden="true"
      data-brand={brand}
    >
      {glyph}
    </span>
  );
}

// ============================================================================
// Unified Lucide-Spec Action Icons (24×24, stroke 1.75, round caps/joins, 16px)
// ============================================================================

/** Crisp paper-plane send icon for Beam-to-AGY transient attachment */
export function BeamToAgyIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M21.5 2.5L10.5 13.5" />
      <path d="M21.5 2.5L14.5 21.5L10.5 13.5L2.5 9.5L21.5 2.5Z" />
    </svg>
  );
}

export function WorktreeBranchIcon({ size = 14, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <circle cx="6.5" cy="6" r="2.2" />
      <circle cx="6.5" cy="18" r="2.2" />
      <circle cx="17.5" cy="9" r="2.2" />
      <line x1="6.5" y1="8.2" x2="6.5" y2="15.8" />
      <path d="M17.5 11.2C17.5 14.2 14.5 15 11 15H6.5" />
    </svg>
  );
}

export function PencilIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M12 20h9" />
      <path d="M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4Z" />
    </svg>
  );
}

export function MoveIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M15 3h4a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2h-4" />
      <polyline points="10 17 15 12 10 7" />
      <line x1="15" y1="12" x2="3" y2="12" />
    </svg>
  );
}

export function HistoryIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M3.5 12a8.5 8.5 0 1 0 2.5-6.05L3.5 8.5" />
      <polyline points="3.5 4.2 3.5 8.5 7.8 8.5" />
      <polyline points="12 7.5 12 12.2 15.2 14" />
    </svg>
  );
}

export function StopIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="currentColor"
      class={className}
      aria-hidden="true"
    >
      <rect x="6.5" y="6.5" width="11" height="11" rx="2.4" />
    </svg>
  );
}

/** Fuller stop square proportioned to match Antigravity's native circular composer stop button */
export function ComposerStopIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="currentColor"
      class={className}
      aria-hidden="true"
    >
      <rect x="5.5" y="5.5" width="13" height="13" rx="2.4" />
    </svg>
  );
}

export function TrashIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <polyline points="4 7 20 7" />
      <path d="M9.5 7V4.8C9.5 4.35 9.85 4 10.3 4H13.7C14.15 4 14.5 4.35 14.5 4.8V7" />
      <path d="M6.2 7L7.1 19.2C7.15 19.85 7.7 20.35 8.35 20.35H15.65C16.3 20.35 16.85 19.85 16.9 19.2L17.8 7" />
    </svg>
  );
}

export function CloseIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <line x1="18" y1="6" x2="6" y2="18" />
      <line x1="6" y1="6" x2="18" y2="18" />
    </svg>
  );
}

export function BackIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <line x1="19" y1="12" x2="5" y2="12" />
      <polyline points="11 18 5 12 11 6" />
    </svg>
  );
}

export interface ChevronIconProps extends IconProps {
  direction?: "up" | "down" | "left" | "right";
}

export function ChevronIcon({
  size = 16,
  direction = "down",
  className,
}: ChevronIconProps): JSX.Element {
  const rotation =
    direction === "up"
      ? "rotate(180deg)"
      : direction === "left"
        ? "rotate(90deg)"
        : direction === "right"
          ? "rotate(-90deg)"
          : undefined;

  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      style={rotation ? { transform: rotation } : undefined}
      aria-hidden="true"
    >
      <polyline points="6 9 12 15 18 9" />
    </svg>
  );
}

export function CheckIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.95"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <polyline points="5 12.5 9.8 17.3 19.2 7.5" />
    </svg>
  );
}

export function CopyIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <rect x="9" y="9" width="11" height="11" rx="2" />
      <path d="M5 15H4.5A1.5 1.5 0 0 1 3 13.5V4.5A1.5 1.5 0 0 1 4.5 3H13.5A1.5 1.5 0 0 1 15 4.5V5" />
    </svg>
  );
}

export function PlusIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      class={className}
      aria-hidden="true"
    >
      <line x1="12" y1="5" x2="12" y2="19" />
      <line x1="5" y1="12" x2="19" y2="12" />
    </svg>
  );
}

export function SendIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <line x1="5" y1="12" x2="18.5" y2="12" />
      <polyline points="12.5 6 18.5 12 12.5 18" />
    </svg>
  );
}

export const SendArrowIcon = SendIcon;

export function CollapseIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <polyline points="7 10 12 5.5 17 10" />
      <polyline points="7 18.5 12 14 17 18.5" />
    </svg>
  );
}

export function GridOverviewIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <rect x="3.5" y="3.5" width="7" height="7" rx="1.6" />
      <rect x="13.5" y="3.5" width="7" height="7" rx="1.6" />
      <rect x="3.5" y="13.5" width="7" height="7" rx="1.6" />
      <rect x="13.5" y="13.5" width="7" height="7" rx="1.6" />
    </svg>
  );
}

export function ForkIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <circle cx="6" cy="6" r="2.25" />
      <circle cx="18" cy="6" r="2.25" />
      <circle cx="12" cy="18" r="2.25" />
      <path d="M6 8.25v1.25a3.5 3.5 0 0 0 3.5 3.5h5a3.5 3.5 0 0 0 3.5-3.5V8.25" />
      <line x1="12" y1="13" x2="12" y2="15.75" />
    </svg>
  );
}

// ============================================================================
// Semantic Tool & Navigation Icons (Lucide-spec 24×24, stroke 1.75)
// ============================================================================

export function FileReadIcon({ size = 13, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8Z" />
      <polyline points="14 2 14 8 20 8" />
      <line x1="8" y1="13" x2="16" y2="13" />
      <line x1="8" y1="17" x2="13" y2="17" />
    </svg>
  );
}

export function SearchIcon({ size = 13, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <circle cx="11" cy="11" r="7" />
      <line x1="20" y1="20" x2="16" y2="16" />
    </svg>
  );
}

export function FolderFindIcon({ size = 13, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" />
    </svg>
  );
}

export function FileEditIcon({ size = 13, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-7" />
      <path d="M18.4 3.6a2 2 0 0 1 2.8 2.8L13 14.6l-3.5 1 1-3.5Z" />
    </svg>
  );
}

export function TerminalIcon({ size = 13, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <polyline points="4 17 10 11 4 5" />
      <line x1="12" y1="19" x2="20" y2="19" />
    </svg>
  );
}

export function WrenchIcon({ size = 13, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76Z" />
    </svg>
  );
}

export function ThoughtIcon({ size = 13, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.75"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M12 3l1.6 4.4L18 9l-4.4 1.6L12 15l-1.6-4.4L6 9l4.4-1.6L12 3Z" />
      <path d="M19 15l.7 1.8L21.5 17.5l-1.8.7L19 20l-.7-1.8-1.8-.7 1.8-.7L19 15Z" />
    </svg>
  );
}

export function ArrowDownIcon({ size = 13, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.9"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <line x1="12" y1="5" x2="12" y2="19" />
      <polyline points="6 13 12 19 18 13" />
    </svg>
  );
}

export function ToolGlyph({
  toolName,
  size = 13,
  className,
}: {
  toolName: string;
  size?: number;
  className?: string;
}): JSX.Element {
  const k = toolName.trim().toLowerCase();
  if (k === "read" || k === "cat" || k === "head" || k === "tail" || k === "read_file") {
    return <FileReadIcon size={size} className={className} />;
  }
  if (k === "grep" || k === "rg" || k === "search") {
    return <SearchIcon size={size} className={className} />;
  }
  if (k === "find" || k === "glob" || k === "fd" || k === "ls" || k === "list") {
    return <FolderFindIcon size={size} className={className} />;
  }
  if (k === "edit" || k === "write" || k === "patch" || k === "apply_patch" || k === "edit_file" || k === "write_file") {
    return <FileEditIcon size={size} className={className} />;
  }
  if (k === "bash" || k === "shell" || k === "exec" || k === "powershell" || k === "sh" || k === "zsh") {
    return <TerminalIcon size={size} className={className} />;
  }
  return <WrenchIcon size={size} className={className} />;
}

// ============================================================================
// Cloud / Router / Inference Platform Icons (for /login & /logout)
// ============================================================================

export function AmazonBedrockIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} aria-hidden="true">
      <path d="M12 2.6L20.4 7.3v9.4L12 21.4 3.6 16.7V7.3L12 2.6Z" fill="#FF9900" fill-opacity="0.18" stroke="#FF9900" stroke-width="1.75" stroke-linejoin="round" />
      <path d="M3.8 7.5L12 12l8.2-4.5M12 12v9.2" stroke="#FF9900" stroke-width="1.6" stroke-linejoin="round" />
      <circle cx="12" cy="7.3" r="1.4" fill="#FFB84D" />
    </svg>
  );
}

export function AzureIcon({ size = 16, className }: IconProps): JSX.Element {
  const g = useSvgId("az-g");
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} aria-hidden="true">
      <defs>
        <linearGradient id={g} x1="4" y1="20" x2="20" y2="4" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#0078D4" />
          <stop offset="100%" stop-color="#3CCBF4" />
        </linearGradient>
      </defs>
      <path d="M13.6 3.5L6.5 18.8H2.8L9.6 6.2l4-2.7Z" fill={`url(#${g})`} />
      <path d="M14.2 3.5l7 15.3h-7.8l-3.2-3.4 5.7-1.1-3.3-6.6 1.6-4.2Z" fill="#0078D4" fill-opacity="0.88" />
    </svg>
  );
}

export function GitHubCopilotIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" class={className} aria-hidden="true">
      <path d="M4.5 11.5c0-4.1 3.3-6.8 7.5-6.8s7.5 2.7 7.5 6.8" />
      <rect x="3.5" y="10.2" width="17" height="7.8" rx="4" fill="currentColor" fill-opacity="0.14" />
      <circle cx="9.2" cy="14.1" r="1.35" fill="currentColor" stroke="none" />
      <circle cx="14.8" cy="14.1" r="1.35" fill="currentColor" stroke="none" />
      <path d="M12 4.7V3" />
    </svg>
  );
}

export function OpenRouterIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="#8B5CF6" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class={className} aria-hidden="true">
      <path d="M4 12h4l4-5.5h8M8 12l4 5.5h8" />
      <polyline points="17 4.2 20 6.5 17 8.8" stroke="#A78BFA" />
      <polyline points="17 15.2 20 17.5 17 19.8" stroke="#6366F1" />
      <circle cx="4.2" cy="12" r="1.6" fill="#A78BFA" stroke="none" />
    </svg>
  );
}

export function CloudflareIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} aria-hidden="true">
      <path d="M6.8 17.2h10.8a3.2 3.2 0 0 0 .5-6.36 4.7 4.7 0 0 0-8.9-1.1A3.4 3.4 0 0 0 6.8 17.2Z" fill="#F38020" />
      <path d="M18.2 17.2h1.9a2.1 2.1 0 0 0 .2-4.18 2.9 2.9 0 0 0-2.6-1.6" stroke="#FAAE40" stroke-width="1.6" stroke-linecap="round" />
    </svg>
  );
}

export function HuggingFaceIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} aria-hidden="true">
      <circle cx="12" cy="12" r="8.6" fill="#FFD21E" />
      <circle cx="9" cy="10.2" r="1.25" fill="#1F2937" />
      <circle cx="15" cy="10.2" r="1.25" fill="#1F2937" />
      <path d="M8.2 13.6c1 2.1 6.6 2.1 7.6 0" stroke="#1F2937" stroke-width="1.65" stroke-linecap="round" />
      <path d="M5.4 16.5l1.6-2M18.6 16.5l-1.6-2" stroke="#D97706" stroke-width="1.6" stroke-linecap="round" />
    </svg>
  );
}

export function NvidiaIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} aria-hidden="true">
      <rect x="2.8" y="4.5" width="18.4" height="15" rx="3.5" fill="#76B900" fill-opacity="0.18" stroke="#76B900" stroke-width="1.7" />
      <path d="M6.6 12.2c1.6-2.8 4.4-4 7.5-3.4 1.6.3 2.8 1.2 3.3 2.4-1.5 2.4-4.2 3.8-7.4 3.4-1.5-.2-2.7-1.1-3.4-2.4Z" stroke="#76B900" stroke-width="1.7" stroke-linejoin="round" />
      <circle cx="12.2" cy="11.9" r="1.6" fill="#76B900" />
    </svg>
  );
}

export function VercelIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="currentColor" class={className} aria-hidden="true">
      <polygon points="12 3.8 21.2 19.6 2.8 19.6" />
    </svg>
  );
}

export function GroqIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} aria-hidden="true">
      <rect x="2.8" y="2.8" width="18.4" height="18.4" rx="5" fill="#F55036" />
      <path d="M12 7.2a4.8 4.8 0 1 0 4.8 4.8v-1.2" stroke="#FFFFFF" stroke-width="2.1" stroke-linecap="round" />
      <path d="M12 12v4.6" stroke="#FFFFFF" stroke-width="2.1" stroke-linecap="round" />
    </svg>
  );
}

export function FireworksIcon({ size = 16, className }: IconProps): JSX.Element {
  const g = useSvgId("fw-g");
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} aria-hidden="true">
      <defs>
        <linearGradient id={g} x1="4" y1="20" x2="20" y2="4" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#6B21A8" />
          <stop offset="100%" stop-color="#EC4899" />
        </linearGradient>
      </defs>
      <circle cx="12" cy="12" r="2.2" fill={`url(#${g})`} />
      <path d="M12 3.5v4M12 16.5v4M3.5 12h4M16.5 12h4M6 6l2.8 2.8M15.2 15.2L18 18M18 6l-2.8 2.8M8.8 15.2L6 18" stroke={`url(#${g})`} stroke-width="2" stroke-linecap="round" />
    </svg>
  );
}

export function TogetherIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} aria-hidden="true">
      <circle cx="8.8" cy="12" r="5" stroke="#0F6FFF" stroke-width="2.1" />
      <circle cx="15.2" cy="12" r="5" stroke="#38BDF8" stroke-width="2.1" />
    </svg>
  );
}

export function CerebrasIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} aria-hidden="true">
      <path d="M17.2 7.4A6.8 6.8 0 1 0 17.2 16.6" stroke="#F15A24" stroke-width="2.1" stroke-linecap="round" />
      <path d="M14.8 9.6A3.8 3.8 0 1 0 14.8 14.4" stroke="#FB923C" stroke-width="1.9" stroke-linecap="round" />
      <circle cx="12" cy="12" r="1.4" fill="#F15A24" />
    </svg>
  );
}

export function AntLingIcon({ size = 16, className }: IconProps): JSX.Element {
  const g = useSvgId("ant-g");
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} aria-hidden="true">
      <defs>
        <linearGradient id={g} x1="4" y1="4" x2="20" y2="20" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#1677FF" />
          <stop offset="100%" stop-color="#36CFC9" />
        </linearGradient>
      </defs>
      <circle cx="12" cy="12" r="8.2" stroke={`url(#${g})`} stroke-width="2" />
      <path d="M8.6 15.2L12 7.8l3.4 7.4M9.8 13h4.4" stroke={`url(#${g})`} stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" />
    </svg>
  );
}

export function OpenCodeIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" class={className} aria-hidden="true">
      <rect x="3.2" y="4.2" width="17.6" height="15.6" rx="3.4" fill="currentColor" fill-opacity="0.1" />
      <polyline points="8.5 9.6 11.4 12 8.5 14.4" />
      <line x1="13" y1="14.4" x2="16" y2="14.4" />
    </svg>
  );
}

const MONOGRAM_PALETTE = [
  "#3B82F6",
  "#8B5CF6",
  "#10B981",
  "#F59E0B",
  "#EC4899",
  "#06B6D4",
  "#6366F1",
  "#F97316",
] as const;

function hashHueColor(seed: string): string {
  let h = 2166136261;
  for (let i = 0; i < seed.length; i += 1) {
    h ^= seed.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return MONOGRAM_PALETTE[Math.abs(h) % MONOGRAM_PALETTE.length];
}

function monogramText(name: string, id: string): string {
  const words = (name || id)
    .split(/[^A-Za-z0-9]+/)
    .filter(Boolean);
  if (words.length >= 2) {
    return `${words[0][0]}${words[1][0]}`.toUpperCase();
  }
  const single = words[0] || id || "?";
  return single.slice(0, 2).toUpperCase();
}

export function ProviderMonogramIcon({
  providerId,
  name,
  size = 16,
  className,
}: IconProps & { providerId: string; name: string }): JSX.Element {
  const color = hashHueColor(providerId || name);
  const label = monogramText(name, providerId);
  return (
    <span
      class={className ? `brand-icon ${className}` : "brand-icon"}
      style={{
        width: `${size}px`,
        height: `${size}px`,
        borderRadius: `${Math.max(4, Math.round(size * 0.28))}px`,
        background: `color-mix(in srgb, ${color} 18%, transparent)`,
        border: `1px solid color-mix(in srgb, ${color} 42%, transparent)`,
        color,
        fontSize: `${Math.max(8, Math.round(size * 0.46))}px`,
        fontWeight: 700,
        letterSpacing: "-0.02em",
        lineHeight: 1,
      }}
      aria-hidden="true"
    >
      {label}
    </span>
  );
}

export interface ProviderIconProps extends IconProps {
  providerId: string;
  name: string;
  brand: ProviderBrand;
}

export function ProviderIcon({
  providerId,
  name,
  brand,
  size = 16,
  className,
}: ProviderIconProps): JSX.Element {
  const id = (providerId || "").toLowerCase();
  let platform: JSX.Element | null = null;
  if (id === "amazon-bedrock" || id.includes("bedrock")) {
    platform = <AmazonBedrockIcon size={size} />;
  } else if (id === "azure" || id.startsWith("azure-")) {
    platform = <AzureIcon size={size} />;
  } else if (id === "github-copilot" || id.includes("copilot")) {
    platform = <GitHubCopilotIcon size={size} />;
  } else if (id === "openrouter") {
    platform = <OpenRouterIcon size={size} />;
  } else if (id.startsWith("cloudflare")) {
    platform = <CloudflareIcon size={size} />;
  } else if (id === "huggingface") {
    platform = <HuggingFaceIcon size={size} />;
  } else if (id === "nvidia") {
    platform = <NvidiaIcon size={size} />;
  } else if (id.startsWith("vercel")) {
    platform = <VercelIcon size={size} />;
  } else if (id === "groq") {
    platform = <GroqIcon size={size} />;
  } else if (id === "fireworks") {
    platform = <FireworksIcon size={size} />;
  } else if (id === "together") {
    platform = <TogetherIcon size={size} />;
  } else if (id === "cerebras") {
    platform = <CerebrasIcon size={size} />;
  } else if (id === "ant-ling") {
    platform = <AntLingIcon size={size} />;
  } else if (id === "opencode" || id.startsWith("opencode-")) {
    platform = <OpenCodeIcon size={size} />;
  }

  if (platform) {
    return (
      <span
        class={className ? `brand-icon ${className}` : "brand-icon"}
        aria-hidden="true"
        data-provider={id}
      >
        {platform}
      </span>
    );
  }

  if (brand !== "other") {
    return <BrandIcon brand={brand} size={size} className={className} />;
  }

  return (
    <ProviderMonogramIcon
      providerId={providerId}
      name={name}
      size={size}
      className={className}
    />
  );
}
