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
  | "tooling"
  | "thinking"
  | "idle"
  | "aborted"
  | "error"
  | "hibernated";

/**
 * Maps node status + live activity kind to the 7-state zero-collision LED tone
 * ("Motion = Energy, Color = Meaning"):
 * - Yellow calm breathe (`thinking`): spawning / thinking
 * - Violet rhythmic pulse (`tooling`): tool / bash / peer / compacting
 * - Cyan vibrant ripple (`streaming`): actively streaming assistant output
 * - Green steady (`idle`): settled cleanly & ready
 * - Orange steady (`aborted`): manually aborted
 * - Red steady + halo (`error`): error / failed run
 * - Slate muted (`hibernated`): process reclaimed to save memory
 */
export function resolveLedTone(
  status: NodeStatus,
  activityKind?: LiveActivityKind | null,
): LedTone {
  switch (status) {
    case "spawning":
      return "thinking";
    case "compacting":
      return "tooling";
    case "running":
      if (activityKind === "streaming") return "streaming";
      if (
        activityKind === "tool" ||
        activityKind === "bash" ||
        activityKind === "peer"
      ) {
        return "tooling";
      }
      return "thinking";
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

export function ledToneLabel(tone: LedTone, isNative?: boolean): string {
  switch (tone) {
    case "streaming":
      return "Streaming response";
    case "tooling":
      return "Running tools / compacting";
    case "thinking":
      return "Thinking";
    case "idle":
      return isNative ? "Recently completed" : "Ready";
    case "aborted":
      return "Aborted";
    case "error":
      return "Error";
    case "hibernated":
      return isNative ? "Idle (read-only transcript)" : "Sleeping (hibernated)";
  }
}

export interface StatusLedProps {
  status: NodeStatus;
  activityKind?: LiveActivityKind | null;
  size?: "sm" | "md";
  isNative?: boolean;
  className?: string;
}

export function StatusLed({
  status,
  activityKind,
  size = "md",
  isNative = false,
  className,
}: StatusLedProps): JSX.Element {
  const tone = resolveLedTone(status, activityKind);
  const label = ledToneLabel(tone, isNative);
  return (
    <span
      class={`pi-led pi-led-${size} is-${tone}${className ? ` ${className}` : ""}`}
      data-tip={label}
      aria-label={label}
    />
  );
}

/** Shared red/orange split LED used when both Error and Aborted states are present. */
export function IssuesSplitLed({
  hasError,
  hasAborted,
  size = "sm",
  className,
}: {
  hasError: boolean;
  hasAborted: boolean;
  size?: "sm" | "md";
  className?: string;
}): JSX.Element {
  const toneCls =
    hasError && hasAborted
      ? "is-mixed-issue"
      : hasError
        ? "is-error"
        : "is-aborted";
  const label =
    hasError && hasAborted
      ? "Errors and aborted runs"
      : hasError
        ? "Errors"
        : "Aborted runs";
  return (
    <span
      class={`pi-led pi-led-${size} ${toneCls}${className ? ` ${className}` : ""}`}
      data-tip={label}
      aria-label={label}
    />
  );
}

/** Semantic status optic color shared across hub halo, Bezier beams, and card reception gleams. */
export function statusOpticColor(
  status: NodeStatus,
  activityKind?: string | null,
): string {
  if (status === "error") return "var(--led-red)";
  if (status === "aborted") return "var(--led-orange)";
  if (
    status === "compacting" ||
    (status === "running" &&
      (activityKind === "tool" ||
        activityKind === "bash" ||
        activityKind === "peer"))
  ) {
    return "var(--led-violet)";
  }
  if (status === "running" && activityKind === "streaming") {
    return "var(--led-cyan)";
  }
  if (status === "spawning" || status === "running") {
    return "var(--led-yellow)";
  }
  if (status === "idle") return "var(--led-green)";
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

/** Official Pi Slice platform emblem (S3: pixel-grid P+i with sliced amber leg & floating spark pixel) */
export function PiSliceMark({ size = 16, className }: IconProps): JSX.Element {
  const gRed = useSvgId("ps-r");
  const gBlue = useSvgId("ps-b");
  const gAmber = useSvgId("ps-y");
  const gSpark = useSvgId("ps-sp");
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
        <linearGradient id={gRed} x1="2" y1="3" x2="15" y2="11" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#FF9B8C" />
          <stop offset="100%" stop-color="#E76351" />
        </linearGradient>
        <linearGradient id={gBlue} x1="2" y1="7.5" x2="11" y2="21" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#5FC0F2" />
          <stop offset="100%" stop-color="#2880C4" />
        </linearGradient>
        <linearGradient id={gAmber} x1="16.8" y1="12.4" x2="21.2" y2="21.4" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#FFD86B" />
          <stop offset="100%" stop-color="#F09E20" />
        </linearGradient>
        <radialGradient id={gSpark} cx="0.5" cy="0.5" r="0.7">
          <stop offset="0%" stop-color="#FFF5B8" />
          <stop offset="55%" stop-color="#60EFFF" />
          <stop offset="100%" stop-color="#3186FF" />
        </radialGradient>
      </defs>
      <path fill={`url(#${gRed})`} d="M2.2 3H15.4V11.8H11V7.4H2.2Z" />
      <path fill={`url(#${gBlue})`} d="M2.2 7.4H6.6V11.8H11V16.2H6.6V20.6H2.2Z" />
      <path fill={`url(#${gAmber})`} d="M16.9 12.6H21.3V21.4H16.9Z" />
      <rect x="17.6" y="4.2" width="3.8" height="3.8" rx="0.8" fill={`url(#${gSpark})`} />
    </svg>
  );
}

/** Official native pi.dev P+i geometry (P2: dual-core spectral radial glow matching AntigravityHubIcon) */
export function PiMark({ size = 16, className }: IconProps): JSX.Element {
  const cP = useSvgId("pi-cp");
  const cI = useSvgId("pi-ci");
  const gC1 = useSvgId("pi-c1");
  const gC2 = useSvgId("pi-c2");
  const gC3 = useSvgId("pi-c3");
  const gW1 = useSvgId("pi-w1");
  const gW2 = useSvgId("pi-w2");
  const pPath = "M0 0H9V6H6V9H3V12H0ZM3 3V6H6V3Z";
  const iPath = "M9 6H12V12H9Z";
  return (
    <svg
      viewBox="-1 -1 14 14"
      width={size}
      height={size}
      fill="none"
      class={className}
      aria-hidden="true"
    >
      <defs>
        <clipPath id={cP}>
          <path fill-rule="evenodd" d={pPath} />
        </clipPath>
        <clipPath id={cI}>
          <path d={iPath} />
        </clipPath>
        <radialGradient id={gC1} cx="0.5" cy="0.5" r="0.5">
          <stop offset="0%" stop-color="#60EFFF" />
          <stop offset="100%" stop-color="#3186FF" stop-opacity="0" />
        </radialGradient>
        <radialGradient id={gC2} cx="0.5" cy="0.5" r="0.5">
          <stop offset="0%" stop-color="#00B95C" />
          <stop offset="100%" stop-color="#00B95C" stop-opacity="0" />
        </radialGradient>
        <radialGradient id={gC3} cx="0.5" cy="0.5" r="0.5">
          <stop offset="0%" stop-color="#8B72FF" />
          <stop offset="100%" stop-color="#8B72FF" stop-opacity="0" />
        </radialGradient>
        <radialGradient id={gW1} cx="0.5" cy="0.5" r="0.5">
          <stop offset="0%" stop-color="#FFE84D" />
          <stop offset="100%" stop-color="#FBBC04" stop-opacity="0" />
        </radialGradient>
        <radialGradient id={gW2} cx="0.5" cy="0.5" r="0.5">
          <stop offset="0%" stop-color="#FC5144" />
          <stop offset="100%" stop-color="#FC5144" stop-opacity="0" />
        </radialGradient>
      </defs>
      <g clip-path={`url(#${cP})`}>
        <rect x="0" y="0" width="9" height="12" fill="#3186FF" />
        <circle cx="1.8" cy="1.8" r="6.2" fill={`url(#${gC1})`} />
        <circle cx="1.2" cy="11" r="5.6" fill={`url(#${gC2})`} />
        <circle cx="8.5" cy="4" r="5" fill={`url(#${gC3})`} />
      </g>
      <g clip-path={`url(#${cI})`}>
        <rect x="9" y="6" width="3" height="6" fill="#F59E0B" />
        <circle cx="10.2" cy="6.6" r="4.2" fill={`url(#${gW1})`} />
        <circle cx="11.6" cy="11.4" r="4.4" fill={`url(#${gW2})`} />
      </g>
    </svg>
  );
}

export const PiNodeIcon = PiMark;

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

/** Direct user-initiated standalone pi-slice hub emblem (Scheme A2, peer to AntigravityHubIcon) */
export function DirectHubIcon({ size = 16, className }: IconProps): JSX.Element {
  return <PiSliceMark size={size} className={className} />;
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

/** Official Lobe Icons OpenAI 6-petal blossom with vivid emerald gradient */
export function OpenAiIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("oai-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      shape-rendering="geometricPrecision"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="2" y1="2" x2="22" y2="22" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#34D399" />
          <stop offset="100%" stop-color="#10A37F" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(0.91) translate(-12 -11.89)">
        <path
          fill={`url(#${gradId})`}
          fill-rule="evenodd"
          d="M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z"
        />
      </g>
    </svg>
  );
}

/** Official Lobe Icons Anthropic Claude terracotta starburst */
export function ClaudeIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("cld-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      shape-rendering="geometricPrecision"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="2" y1="2" x2="22" y2="22" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#F29B74" />
          <stop offset="100%" stop-color="#D97757" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(0.86) translate(-12 -12)">
        <path
          fill={`url(#${gradId})`}
          d="M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z"
        />
      </g>
    </svg>
  );
}

/** Official Lobe Icons DeepSeek whale with royal-blue optical gradient */
export function DeepSeekIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("ds-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      shape-rendering="geometricPrecision"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="1" y1="4" x2="23" y2="20" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#6E8BFF" />
          <stop offset="100%" stop-color="#3B5BFF" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(0.95) translate(-12 -11.83)">
        <path
          fill={`url(#${gradId})`}
          d="M23.748 4.482c-.254-.124-.364.113-.512.234-.051.039-.094.09-.137.136-.372.397-.806.657-1.373.626-.829-.046-1.537.214-2.163.848-.133-.782-.575-1.248-1.247-1.548-.352-.156-.708-.311-.955-.65-.172-.241-.219-.51-.305-.774-.055-.16-.11-.323-.293-.35-.2-.031-.278.136-.356.276-.313.572-.434 1.202-.422 1.84.027 1.436.633 2.58 1.838 3.393.137.093.172.187.129.323-.082.28-.18.552-.266.833-.055.179-.137.217-.329.14a5.526 5.526 0 01-1.736-1.18c-.857-.828-1.631-1.742-2.597-2.458a11.365 11.365 0 00-.689-.471c-.985-.957.13-1.743.388-1.836.27-.098.093-.432-.779-.428-.872.004-1.67.295-2.687.684a3.055 3.055 0 01-.465.137 9.597 9.597 0 00-2.883-.102c-1.885.21-3.39 1.102-4.497 2.623C.082 8.606-.231 10.684.152 12.85c.403 2.284 1.569 4.175 3.36 5.653 1.858 1.533 3.997 2.284 6.438 2.14 1.482-.085 3.133-.284 4.994-1.86.47.234.962.327 1.78.397.63.059 1.236-.03 1.705-.128.735-.156.684-.837.419-.961-2.155-1.004-1.682-.595-2.113-.926 1.096-1.296 2.746-2.642 3.392-7.003.05-.347.007-.565 0-.845-.004-.17.035-.237.23-.256a4.173 4.173 0 001.545-.475c1.396-.763 1.96-2.015 2.093-3.517.02-.23-.004-.467-.247-.588zM11.581 18c-2.089-1.642-3.102-2.183-3.52-2.16-.392.024-.321.471-.235.763.09.288.207.486.371.739.114.167.192.416-.113.603-.673.416-1.842-.14-1.897-.167-1.361-.802-2.5-1.86-3.301-3.307-.774-1.393-1.224-2.887-1.298-4.482-.02-.386.093-.522.477-.592a4.696 4.696 0 011.529-.039c2.132.312 3.946 1.265 5.468 2.774.868.86 1.525 1.887 2.202 2.891.72 1.066 1.494 2.082 2.48 2.914.348.292.625.514.891.677-.802.09-2.14.11-3.054-.614zm1-6.44a.306.306 0 01.415-.287.302.302 0 01.2.288.306.306 0 01-.31.307.303.303 0 01-.304-.308zm3.11 1.596c-.2.081-.399.151-.59.16a1.245 1.245 0 01-.798-.254c-.274-.23-.47-.358-.552-.758a1.73 1.73 0 01.016-.588c.07-.327-.008-.537-.239-.727-.187-.156-.426-.199-.688-.199a.559.559 0 01-.254-.078c-.11-.054-.2-.19-.114-.358.028-.054.16-.186.192-.21.356-.202.767-.136 1.146.016.352.144.618.408 1.001.782.391.451.462.576.685.914.176.265.336.537.445.848.067.195-.019.354-.25.452z"
        />
      </g>
    </svg>
  );
}

/** Official Lobe Icons Qwen triangular knot with indigo-violet gradient */
export function QwenIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("qwn-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      shape-rendering="geometricPrecision"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="2" y1="2" x2="22" y2="22" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#8B5CF6" />
          <stop offset="100%" stop-color="#3B5BFF" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(0.86) translate(-11.8 -12)">
        <path
          fill={`url(#${gradId})`}
          d="M19.713 2.825h-5.907c0-.251-.066-.503-.196-.728L12.819.728A1.46 1.46 0 0 0 11.559 0h-1.58c-.52 0-1 .275-1.26.728l-2.42 4.19a1.45 1.45 0 0 0 0 1.453l.791 1.37c.26.448.74.727 1.26.727h11.36c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451l-.79-1.37a1.46 1.46 0 0 0-1.26-.728zM.195 9.905l2.951 5.115a1.46 1.46 0 0 0-.531.531l-.791 1.37a1.45 1.45 0 0 0 0 1.452l.79 1.37c.26.448.74.727 1.26.727h4.84c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451L5.086 7.083a1.46 1.46 0 0 0-1.26-.728h-1.58c-.52 0-1 .276-1.26.728l-.79 1.37a1.45 1.45 0 0 0 0 1.452m15.888 13.367 2.951-5.115c.217.125.469.196.728.196h1.582c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451l-2.42-4.191a1.46 1.46 0 0 0-1.259-.728h-1.582c-.52 0-1 .276-1.259.728l-5.678 9.838a1.45 1.45 0 0 0 0 1.452l.79 1.37c.26.448.74.727 1.26.727h1.582c.52 0 1-.275 1.26-.728z"
        />
      </g>
    </svg>
  );
}

/** Official Lobe Icons Kimi mark with electric-blue spark */
export function KimiIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      shape-rendering="geometricPrecision"
      aria-hidden="true"
    >
      <g transform="translate(12 12) scale(0.98) translate(-13.38 -10)">
        <path d="M21.846 0a1.923 1.923 0 110 3.846H20.15a.226.226 0 01-.227-.226V1.923C19.923.861 20.784 0 21.846 0z" fill="#1783FF" />
        <path
          fill="currentColor"
          d="M11.065 11.199l7.257-7.2c.137-.136.06-.41-.116-.41H14.3a.164.164 0 00-.117.051l-7.82 7.756c-.122.12-.302.013-.302-.179V3.82c0-.127-.083-.23-.185-.23H3.186c-.103 0-.186.103-.186.23V19.77c0 .128.083.23.186.23h2.69c.103 0 .186-.102.186-.23v-3.25c0-.069.025-.135.069-.178l2.424-2.406a.158.158 0 01.205-.023l6.484 4.772a7.677 7.677 0 003.453 1.283c.108.012.2-.095.2-.23v-3.06c0-.117-.07-.212-.164-.227a5.028 5.028 0 01-2.027-.807l-5.613-4.064c-.117-.078-.132-.279-.028-.381z"
        />
      </g>
    </svg>
  );
}

/** Official Lobe Icons Grok slash-orbit mark */
export function GrokIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="currentColor"
      fill-rule="evenodd"
      class={className}
      shape-rendering="geometricPrecision"
      aria-hidden="true"
    >
      <g transform="translate(12 12) scale(0.90) translate(-12 -12.02)">
        <path d="M9.27 15.29l7.978-5.897c.391-.29.95-.177 1.137.272.98 2.369.542 5.215-1.41 7.169-1.951 1.954-4.667 2.382-7.149 1.406l-2.711 1.257c3.889 2.661 8.611 2.003 11.562-.953 2.341-2.344 3.066-5.539 2.388-8.42l.006.007c-.983-4.232.242-5.924 2.75-9.383.06-.082.12-.164.179-.248l-3.301 3.305v-.01L9.267 15.292M7.623 16.723c-2.792-2.67-2.31-6.801.071-9.184 1.761-1.763 4.647-2.483 7.166-1.425l2.705-1.25a7.808 7.808 0 00-1.829-1A8.975 8.975 0 005.984 5.83c-2.533 2.536-3.33 6.436-1.962 9.764 1.022 2.487-.653 4.246-2.34 6.022-.599.63-1.199 1.259-1.682 1.925l7.62-6.815" />
      </g>
    </svg>
  );
}

/** Official Lobe Icons Meta infinity ribbon with luminous blue gradient */
export function MetaLlamaIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradA = useSvgId("mta-a");
  const gradB = useSvgId("mta-b");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      shape-rendering="geometricPrecision"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradA} x1="0" y1="4" x2="24" y2="20" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#0082FB" />
          <stop offset="100%" stop-color="#0064E0" />
        </linearGradient>
        <linearGradient id={gradB} x1="12" y1="4" x2="24" y2="18" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#007CF6" />
          <stop offset="100%" stop-color="#0082FB" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(0.96) translate(-12 -12)">
        <path d="M6.897 4h-.024l-.031 2.615h.022c1.715 0 3.046 1.357 5.94 6.246l.175.297.012.02 1.62-2.438-.012-.019a48.763 48.763 0 00-1.098-1.716 28.01 28.01 0 00-1.175-1.629C10.413 4.932 8.812 4 6.896 4z" fill={`url(#${gradA})`} />
        <path d="M6.873 4C4.95 4.01 3.247 5.258 2.02 7.17a4.352 4.352 0 00-.01.017l2.254 1.231.011-.017c.718-1.083 1.61-1.774 2.568-1.785h.021L6.896 4h-.023z" fill={`url(#${gradA})`} />
        <path d="M2.019 7.17l-.011.017C1.2 8.447.598 9.995.274 11.664l-.005.022 2.534.6.004-.022c.27-1.467.786-2.828 1.456-3.845l.011-.017L2.02 7.17z" fill={`url(#${gradA})`} />
        <path d="M2.807 12.264l-2.533-.6-.005.022c-.177.918-.267 1.851-.269 2.786v.023l2.598.233v-.023a12.591 12.591 0 01.21-2.44z" fill="#007CF6" />
        <path d="M2.677 15.537a5.462 5.462 0 01-.079-.813v-.022L0 14.468v.024a8.89 8.89 0 00.146 1.652l2.535-.585a4.106 4.106 0 01-.004-.022z" fill="#007FF9" />
        <path d="M3.27 16.89c-.284-.31-.484-.756-.589-1.328l-.004-.021-2.535.585.004.021c.192 1.01.568 1.85 1.106 2.487l.014.017 2.018-1.745a2.106 2.106 0 01-.015-.016z" fill="#0082FB" />
        <path d="M10.78 9.654c-1.528 2.35-2.454 3.825-2.454 3.825-2.035 3.2-2.739 3.917-3.871 3.917a1.545 1.545 0 01-1.186-.508l-2.017 1.744.014.017C2.01 19.518 3.058 20 4.356 20c1.963 0 3.374-.928 5.884-5.33l1.766-3.13a41.283 41.283 0 00-1.227-1.886z" fill="#0082FB" />
        <path d="M13.502 5.946l-.016.016c-.4.43-.786.908-1.16 1.416.378.483.768 1.024 1.175 1.63.48-.743.928-1.345 1.367-1.807l.016-.016-1.382-1.24z" fill={`url(#${gradB})`} />
        <path d="M20.918 5.713C19.853 4.633 18.583 4 17.225 4c-1.432 0-2.637.787-3.723 1.944l-.016.016 1.382 1.24.016-.017c.715-.747 1.408-1.12 2.176-1.12.826 0 1.6.39 2.27 1.075l.015.016 1.589-1.425-.016-.016z" fill="#0082FB" />
        <path d="M23.998 14.125c-.06-3.467-1.27-6.566-3.064-8.396l-.016-.016-1.588 1.424.015.016c1.35 1.392 2.277 3.98 2.361 6.971v.023h2.292v-.022z" fill={`url(#${gradB})`} />
        <path d="M23.998 14.15v-.023h-2.292v.022c.004.14.006.282.006.424 0 .815-.121 1.474-.368 1.95l-.011.022 1.708 1.782.013-.02c.62-.96.946-2.293.946-3.91 0-.083 0-.165-.002-.247z" fill="#0080F9" />
        <path d="M21.344 16.52l-.011.02c-.214.402-.519.67-.917.787l.778 2.462a3.493 3.493 0 00.438-.182 3.558 3.558 0 001.366-1.218l.044-.065.012-.02-1.71-1.784z" fill="#007CF6" />
        <path d="M19.92 17.393c-.262 0-.492-.039-.718-.14l-.798 2.522c.449.153.927.222 1.46.222.492 0 .943-.073 1.352-.215l-.78-2.462c-.167.05-.341.075-.517.073z" fill="#0377EF" />
        <path d="M18.323 16.534l-.014-.017-1.836 1.914.016.017c.637.682 1.246 1.105 1.937 1.337l.797-2.52c-.291-.125-.573-.353-.9-.731z" fill="#0471E9" />
        <path d="M18.309 16.515c-.55-.642-1.232-1.712-2.303-3.44l-1.396-2.336-.011-.02-1.62 2.438.012.02.989 1.668c.959 1.61 1.74 2.774 2.493 3.585l.016.016 1.834-1.914a2.353 2.353 0 01-.014-.017z" fill={`url(#${gradA})`} />
      </g>
    </svg>
  );
}

/** Frameless official Xiaomi `mi` geometric glyph (no outer box, ~84% optical fill for razor-sharp 15px rendering) */
export function XiaomiIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("mi-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      shape-rendering="geometricPrecision"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="1" y1="6" x2="23" y2="18" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#FF8A2B" />
          <stop offset="100%" stop-color="#FF5500" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(1.60) translate(-11.94 -12)" fill={`url(#${gradId})`}>
        <path d="M4.906 7.405h5.624c1.47 0 3.007.068 3.764.827.746.746.827 2.233.83 3.676v4.54a.15.15 0 0 1-.152.147h-1.947a.15.15 0 0 1-.152-.148V11.83c-.002-.806-.048-1.634-.464-2.051-.358-.36-1.026-.441-1.72-.458H7.158a.15.15 0 0 0-.151.147v6.98a.15.15 0 0 1-.152.148H4.906a.15.15 0 0 1-.15-.148V7.554a.15.15 0 0 1 .15-.149z" />
        <path d="M17.037 7.405h1.949a.15.15 0 0 1 .15.15v8.892a.15.15 0 0 1-.15.148h-1.949a.15.15 0 0 1-.151-.148V7.554a.15.15 0 0 1 .151-.149z" />
        <path d="M8.92 10.948h2.046c.083 0 .15.066.15.147v5.352a.15.15 0 0 1-.15.148H8.92a.15.15 0 0 1-.152-.148v-5.352a.15.15 0 0 1 .152-.147Z" />
      </g>
    </svg>
  );
}

/** Official Lobe Icons Z.ai / GLM geometric Z mark with luminous cyan-blue gradient */
export function GlmIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("glm-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      shape-rendering="geometricPrecision"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="0" y1="2" x2="24" y2="22" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#38BDF8" />
          <stop offset="100%" stop-color="#3859FF" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(0.88) translate(-12 -12)">
        <path
          fill={`url(#${gradId})`}
          fill-rule="evenodd"
          d="M12.105 2L9.927 4.953H.653L2.83 2h9.276zM23.254 19.048L21.078 22h-9.242l2.174-2.952h9.244zM24 2L9.264 22H0L14.736 2H24z"
        />
      </g>
    </svg>
  );
}

/** Official Lobe Icons MiniMax dual-wave mark with rose-coral gradient */
export function MinimaxIcon({ size = 16, className }: IconProps): JSX.Element {
  const gradId = useSvgId("mm-g");
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      shape-rendering="geometricPrecision"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="0" y1="12" x2="24" y2="12" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#E2167E" />
          <stop offset="100%" stop-color="#FE603C" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(0.92) translate(-12 -12)">
        <path
          fill={`url(#${gradId})`}
          d="M16.278 2c1.156 0 2.093.927 2.093 2.07v12.501a.74.74 0 00.744.709.74.74 0 00.743-.709V9.099a2.06 2.06 0 012.071-2.049A2.06 2.06 0 0124 9.1v6.561a.649.649 0 01-.652.645.649.649 0 01-.653-.645V9.1a.762.762 0 00-.766-.758.762.762 0 00-.766.758v7.472a2.037 2.037 0 01-2.048 2.026 2.037 2.037 0 01-2.048-2.026v-12.5a.785.785 0 00-.788-.753.785.785 0 00-.789.752l-.001 15.904A2.037 2.037 0 0113.441 22a2.037 2.037 0 01-2.048-2.026V18.04c0-.356.292-.645.652-.645.36 0 .652.289.652.645v1.934c0 .263.142.506.372.638.23.131.514.131.744 0a.734.734 0 00.372-.638V4.07c0-1.143.937-2.07 2.093-2.07zm-5.674 0c1.156 0 2.093.927 2.093 2.07v11.523a.648.648 0 01-.652.645.648.648 0 01-.652-.645V4.07a.785.785 0 00-.789-.78.785.785 0 00-.789.78v14.013a2.06 2.06 0 01-2.07 2.048 2.06 2.06 0 01-2.071-2.048V9.1a.762.762 0 00-.766-.758.762.762 0 00-.766.758v3.8a2.06 2.06 0 01-2.071 2.049A2.06 2.06 0 010 12.9v-1.378c0-.357.292-.646.652-.646.36 0 .653.29.653.646V12.9c0 .418.343.757.766.757s.766-.339.766-.757V9.099a2.06 2.06 0 012.07-2.048 2.06 2.06 0 012.071 2.048v8.984c0 .419.343.758.767.758.423 0 .766-.339.766-.758V4.07c0-1.143.937-2.07 2.093-2.07z"
        />
      </g>
    </svg>
  );
}

/** Official Lobe Icons Mistral stepped gold-to-crimson M bars */
export function MistralIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      class={className}
      shape-rendering="geometricPrecision"
      aria-hidden="true"
    >
      <g transform="translate(12 12) scale(0.95) translate(-12 -11.97)">
        <path d="M3.428 3.4h3.429v3.428H3.428V3.4zm13.714 0h3.43v3.428h-3.43V3.4z" fill="#FFD800" />
        <path d="M3.428 6.828h6.857v3.429H3.429V6.828zm10.286 0h6.857v3.429h-6.857V6.828z" fill="#FFAF00" />
        <path d="M3.428 10.258h17.144v3.428H3.428v-3.428z" fill="#FF8205" />
        <path d="M3.428 13.686h3.429v3.428H3.428v-3.428zm6.858 0h3.429v3.428h-3.429v-3.428zm6.856 0h3.43v3.428h-3.43v-3.428z" fill="#FA500F" />
        <path d="M0 17.114h10.286v3.429H0v-3.429zm13.714 0H24v3.429H13.714v-3.429z" fill="#E10500" />
      </g>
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

export function ResumeIcon({ size = 16, className }: IconProps): JSX.Element {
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
      <path d="M7.25 5.3a1 1 0 0 1 1.52-.85l10.6 6.7a1 1 0 0 1 0 1.7l-10.6 6.7a1 1 0 0 1-1.52-.85V5.3Z" />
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
  const g = useSvgId("bdr-g");
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <defs>
        <linearGradient id={g} x1="20" y1="3" x2="4" y2="21" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#6350FB" />
          <stop offset="50%" stop-color="#3D8FFF" />
          <stop offset="100%" stop-color="#9AD8F8" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(0.96) translate(-12.5 -12)">
        <path
          fill={`url(#${g})`}
          d="M13.05 15.513h3.08c.214 0 .389.177.389.394v1.82a1.704 1.704 0 011.296 1.661c0 .943-.755 1.708-1.685 1.708-.931 0-1.686-.765-1.686-1.708 0-.807.554-1.484 1.297-1.662v-1.425h-2.69v4.663a.395.395 0 01-.188.338l-2.69 1.641a.385.385 0 01-.405-.002l-4.926-3.086a.395.395 0 01-.185-.336V16.3L2.196 14.87A.395.395 0 012 14.555V9.406c0-.14.073-.27.192-.34l2.465-1.462V4.448c0-.129.062-.249.165-.322l.021-.014L9.77 1.058a.385.385 0 01.407 0l2.69 1.675a.395.395 0 01.185.336V7.6h3.856V5.683a1.704 1.704 0 01-1.296-1.662c0-.943.755-1.708 1.685-1.708.931 0 1.685.765 1.685 1.708 0 .807-.553 1.484-1.296 1.662v2.311a.391.391 0 01-.389.394h-4.245v1.806h6.624a1.69 1.69 0 011.64-1.313c.93 0 1.685.764 1.685 1.707 0 .943-.754 1.708-1.685 1.708a1.69 1.69 0 01-1.64-1.314H13.05v1.937h4.953l.915 1.18a1.66 1.66 0 01.84-.227c.931 0 1.685.764 1.685 1.707 0 .943-.754 1.708-1.685 1.708-.93 0-1.685-.765-1.685-1.708 0-.346.102-.668.276-.937l-.724-.935H13.05v1.806zM9.973 1.856L7.93 3.122V6.09h-.778V3.604L5.435 4.669v2.945l2.11 1.36L9.712 7.61V5.334h.778V7.83c0 .136-.07.263-.184.335L7.963 9.638v2.081l1.422 1.009-.446.646-1.406-.998-1.53 1.005-.423-.66 1.605-1.055v-1.99L5.038 8.29l-2.26 1.34v1.676l1.972-1.189.398.677-2.37 1.429V14.3l2.166 1.258 2.27-1.368.397.677-2.176 1.311V19.3l1.876 1.175 2.365-1.426.398.678-2.017 1.216 1.918 1.201 2.298-1.403v-5.78l-4.758 2.893-.4-.675 5.158-3.136V3.289L9.972 1.856zM16.13 18.47a.913.913 0 00-.908.92c0 .507.406.918.908.918a.913.913 0 00.907-.919.913.913 0 00-.907-.92zm3.63-3.81a.913.913 0 00-.908.92c0 .508.406.92.907.92a.913.913 0 00.908-.92.913.913 0 00-.908-.92zm1.555-4.99a.913.913 0 00-.908.92c0 .507.407.918.908.918a.913.913 0 00.907-.919.913.913 0 00-.907-.92zM17.296 3.1a.913.913 0 00-.907.92c0 .508.406.92.907.92a.913.913 0 00.908-.92.913.913 0 00-.908-.92z"
        />
      </g>
    </svg>
  );
}

export function AzureIcon({ size = 16, className }: IconProps): JSX.Element {
  const g0 = useSvgId("az-0");
  const g1 = useSvgId("az-1");
  const g2 = useSvgId("az-2");
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <defs>
        <linearGradient id={g0} x1="8.247" x2="1.002" y1="1.626" y2="23.03" gradientUnits="userSpaceOnUse">
          <stop stop-color="#114A8B" />
          <stop offset="1" stop-color="#0669BC" />
        </linearGradient>
        <linearGradient id={g1} x1="14.042" x2="12.324" y1="15.302" y2="15.888" gradientUnits="userSpaceOnUse">
          <stop stop-opacity="0.3" />
          <stop offset="0.32" stop-opacity="0.1" />
          <stop offset="1" stop-opacity="0" />
        </linearGradient>
        <linearGradient id={g2} x1="12.841" x2="20.793" y1="1.626" y2="22.814" gradientUnits="userSpaceOnUse">
          <stop stop-color="#3CCBF4" />
          <stop offset="1" stop-color="#2892DF" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(0.90) translate(-12 -11.96)">
        <path d="M7.242 1.613A1.11 1.11 0 018.295.857h6.977L8.03 22.316a1.11 1.11 0 01-1.052.755h-5.43a1.11 1.11 0 01-1.053-1.466L7.242 1.613z" fill={`url(#${g0})`} />
        <path d="M18.397 15.296H7.4a.51.51 0 00-.347.882l7.066 6.595c.206.192.477.298.758.298h6.226l-2.706-7.775z" fill="#0078D4" />
        <path d="M15.272.857H7.497L0 23.071h7.775l1.596-4.73 5.068 4.73h6.665l-2.707-7.775h-7.998L15.272.857z" fill={`url(#${g1})`} />
        <path d="M17.193 1.613a1.11 1.11 0 00-1.052-.756h-7.81.035c.477 0 .9.304 1.052.756l6.748 19.992a1.11 1.11 0 01-1.052 1.466h-.12 7.895a1.11 1.11 0 001.052-1.466L17.193 1.613z" fill={`url(#${g2})`} />
      </g>
    </svg>
  );
}

export function GitHubCopilotIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="currentColor" fill-rule="evenodd" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <g transform="translate(12 12) scale(0.94) translate(-12 -12)">
        <path d="M19.245 5.364c1.322 1.36 1.877 3.216 2.11 5.817.622 0 1.2.135 1.592.654l.73.964c.21.278.323.61.323.955v2.62c0 .339-.173.669-.453.868C20.239 19.602 16.157 21.5 12 21.5c-4.6 0-9.205-2.583-11.547-4.258-.28-.2-.452-.53-.453-.868v-2.62c0-.345.113-.679.321-.956l.73-.963c.392-.517.974-.654 1.593-.654l.029-.297c.25-2.446.81-4.213 2.082-5.52 2.461-2.54 5.71-2.851 7.146-2.864h.198c1.436.013 4.685.323 7.146 2.864zm-7.244 4.328c-.284 0-.613.016-.962.05-.123.447-.305.85-.57 1.108-1.05 1.023-2.316 1.18-2.994 1.18-.638 0-1.306-.13-1.851-.464-.516.165-1.012.403-1.044.996a65.882 65.882 0 00-.063 2.884l-.002.48c-.002.563-.005 1.126-.013 1.69.002.326.204.63.51.765 2.482 1.102 4.83 1.657 6.99 1.657 2.156 0 4.504-.555 6.985-1.657a.854.854 0 00.51-.766c.03-1.682.006-3.372-.076-5.053-.031-.596-.528-.83-1.046-.996-.546.333-1.212.464-1.85.464-.677 0-1.942-.157-2.993-1.18-.266-.258-.447-.661-.57-1.108-.32-.032-.64-.049-.96-.05zm-2.525 4.013c.539 0 .976.426.976.95v1.753c0 .525-.437.95-.976.95a.964.964 0 01-.976-.95v-1.752c0-.525.437-.951.976-.951zm5 0c.539 0 .976.426.976.95v1.753c0 .525-.437.95-.976.95a.964.964 0 01-.976-.95v-1.752c0-.525.437-.951.976-.951zM7.635 5.087c-1.05.102-1.935.438-2.385.906-.975 1.037-.765 3.668-.21 4.224.405.394 1.17.657 1.995.657h.09c.649-.013 1.785-.176 2.73-1.11.435-.41.705-1.433.675-2.47-.03-.834-.27-1.52-.63-1.813-.39-.336-1.275-.482-2.265-.394zm6.465.394c-.36.292-.6.98-.63 1.813-.03 1.037.24 2.06.675 2.47.968.957 2.136 1.104 2.776 1.11h.044c.825 0 1.59-.263 1.995-.657.555-.556.765-3.187-.21-4.224-.45-.468-1.335-.804-2.385-.906-.99-.088-1.875.058-2.265.394zM12 7.615c-.24 0-.525.015-.84.044.03.16.045.336.06.526l-.001.159a2.94 2.94 0 01-.014.25c.225-.022.425-.027.612-.028h.366c.187 0 .387.006.612.028-.015-.146-.015-.277-.015-.409.015-.19.03-.365.06-.526a9.29 9.29 0 00-.84-.044z" />
      </g>
    </svg>
  );
}

export function OpenRouterIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="currentColor" fill-rule="evenodd" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <g transform="translate(12 12) scale(0.94) translate(-12 -12.35)">
        <path d="M18.654 3.87a5.087 5.087 0 110 10.174L23.7 19.09c.64.641.187 1.737-.72 1.737H8.48a8.479 8.479 0 010-16.958h10.175zM8.479 7.26a5.087 5.087 0 100 10.176 5.087 5.087 0 000-10.175z" />
      </g>
    </svg>
  );
}

export function CloudflareIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <g transform="translate(12 12) scale(0.96) translate(-12 -12.5)">
        <path d="M16.493 17.4c.135-.52.08-.983-.161-1.338-.215-.328-.592-.519-1.05-.519l-8.663-.109a.148.148 0 01-.135-.082c-.027-.054-.027-.109-.027-.163.027-.082.108-.164.189-.164l8.744-.11c1.05-.054 2.153-.9 2.556-1.937l.511-1.31c.027-.055.027-.11.027-.164C17.92 8.91 15.66 7 12.942 7c-2.503 0-4.628 1.638-5.381 3.903a2.432 2.432 0 00-1.803-.491c-1.21.109-2.153 1.092-2.287 2.32-.027.328 0 .628.054.9C1.56 13.688 0 15.326 0 17.319c0 .19.027.355.027.545 0 .082.08.137.161.137h15.983c.08 0 .188-.055.215-.164l.107-.437" fill="#F38020" />
        <path d="M19.238 11.75h-.242c-.054 0-.108.054-.135.109l-.35 1.2c-.134.52-.08.983.162 1.338.215.328.592.518 1.05.518l1.855.11c.054 0 .108.027.135.082.027.054.027.109.027.163-.027.082-.108.164-.188.164l-1.91.11c-1.05.054-2.153.9-2.557 1.937l-.134.355c-.027.055.026.137.107.137h6.592c.081 0 .162-.055.162-.137.107-.41.188-.846.188-1.31-.027-2.62-2.153-4.777-4.762-4.777" fill="#FCAD32" />
      </g>
    </svg>
  );
}

export function HuggingFaceIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <path d="M2.25 11.535c0-3.407 1.847-6.554 4.844-8.258a9.822 9.822 0 019.687 0c2.997 1.704 4.844 4.851 4.844 8.258 0 5.266-4.337 9.535-9.687 9.535S2.25 16.8 2.25 11.535z" fill="#FF9D0B" />
      <path d="M11.938 20.086c4.797 0 8.687-3.829 8.687-8.551 0-4.722-3.89-8.55-8.687-8.55-4.798 0-8.688 3.828-8.688 8.55 0 4.722 3.89 8.55 8.688 8.55z" fill="#FFD21E" />
      <path d="M11.875 15.113c2.457 0 3.25-2.156 3.25-3.263 0-.576-.393-.394-1.023-.089-.582.283-1.365.675-2.224.675-1.798 0-3.25-1.693-3.25-.586 0 1.107.79 3.263 3.25 3.263h-.003z" fill="#FF323D" />
      <path d="M14.76 9.21c.32.108.445.753.767.585.447-.233.707-.708.659-1.204a1.235 1.235 0 00-.879-1.059 1.262 1.262 0 00-1.33.394c-.322.384-.377.92-.14 1.36.153.283.638-.177.925-.079l-.002.003zm-5.887 0c-.32.108-.448.753-.768.585a1.226 1.226 0 01-.658-1.204c.048-.495.395-.913.878-1.059a1.262 1.262 0 011.33.394c.322.384.377.92.14 1.36-.152.283-.64-.177-.925-.079l.003.003zm1.12 5.34a2.166 2.166 0 011.325-1.106c.07-.02.144.06.219.171l.192.306c.069.1.139.175.209.175.074 0 .15-.074.223-.172l.205-.302c.08-.11.157-.188.234-.165.537.168.986.536 1.25 1.026.932-.724 1.275-1.905 1.275-2.633 0-.508-.306-.426-.81-.19l-.616.296c-.52.24-1.148.48-1.824.48-.676 0-1.302-.24-1.823-.48l-.589-.283c-.52-.248-.838-.342-.838.177 0 .703.32 1.831 1.187 2.56l.18.14z" fill="#3A3B45" />
      <path d="M17.812 10.366a.806.806 0 00.813-.8c0-.441-.364-.8-.813-.8a.806.806 0 00-.812.8c0 .442.364.8.812.8zm-11.624 0a.806.806 0 00.812-.8c0-.441-.364-.8-.812-.8a.806.806 0 00-.813.8c0 .442.364.8.813.8zM4.515 13.073c-.405 0-.765.162-1.017.46a1.455 1.455 0 00-.333.925 1.801 1.801 0 00-.485-.074c-.387 0-.737.146-.985.409a1.41 1.41 0 00-.2 1.722 1.302 1.302 0 00-.447.694c-.06.222-.12.69.2 1.166a1.267 1.267 0 00-.093 1.236c.238.533.81.958 1.89 1.405l.24.096c.768.3 1.473.492 1.478.494.89.243 1.808.375 2.732.394 1.465 0 2.513-.443 3.115-1.314.93-1.342.842-2.575-.274-3.763l-.151-.154c-.692-.684-1.155-1.69-1.25-1.912-.195-.655-.71-1.383-1.562-1.383-.46.007-.889.233-1.15.605-.25-.31-.495-.553-.715-.694a1.87 1.87 0 00-.993-.312zm14.97 0c.405 0 .767.162 1.017.46.216.262.333.588.333.925.158-.047.322-.071.487-.074.388 0 .738.146.985.409a1.41 1.41 0 01.2 1.722c.22.178.377.422.445.694.06.222.12.69-.2 1.166.244.37.279.836.093 1.236-.238.533-.81.958-1.889 1.405l-.239.096c-.77.3-1.475.492-1.48.494-.89.243-1.808.375-2.732.394-1.465 0-2.513-.443-3.115-1.314-.93-1.342-.842-2.575.274-3.763l.151-.154c.695-.684 1.157-1.69 1.252-1.912.195-.655.708-1.383 1.56-1.383.46.007.889.233 1.15.605.25-.31.495-.553.718-.694.244-.162.523-.265.814-.3l.176-.012z" fill="#FF9D0B" />
      <path d="M9.785 20.132c.688-.994.638-1.74-.305-2.667-.945-.928-1.495-2.288-1.495-2.288s-.205-.788-.672-.714c-.468.074-.81 1.25.17 1.971.977.721-.195 1.21-.573.534-.375-.677-1.405-2.416-1.94-2.751-.532-.332-.907-.148-.782.541.125.687 2.357 2.35 2.14 2.707-.218.362-.983-.42-.983-.42S2.953 14.9 2.43 15.46c-.52.558.398 1.026 1.7 1.803 1.308.778 1.41.985 1.225 1.28-.187.295-3.07-2.1-3.34-1.083-.27 1.011 2.943 1.304 2.745 2.006-.2.7-2.265-1.324-2.685-.537-.425.79 2.913 1.718 2.94 1.725 1.075.276 3.813.859 4.77-.522zm4.432 0c-.687-.994-.64-1.74.305-2.667.943-.928 1.493-2.288 1.493-2.288s.205-.788.675-.714c.465.074.807 1.25-.17 1.971-.98.721.195 1.21.57.534.377-.677 1.407-2.416 1.94-2.751.532-.332.91-.148.782.541-.125.687-2.355 2.35-2.137 2.707.215.362.98-.42.98-.42S21.05 14.9 21.57 15.46c.52.558-.395 1.026-1.7 1.803-1.308.778-1.408.985-1.225 1.28.187.295 3.07-2.1 3.34-1.083.27 1.011-2.94 1.304-2.743 2.006.2.7 2.263-1.324 2.685-.537.423.79-2.912 1.718-2.94 1.725-1.077.276-3.815.859-4.77-.522z" fill="#FFD21E" />
    </svg>
  );
}

export function NvidiaIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <g transform="translate(12 12) scale(1.04) translate(-13 -12)">
        <path
          fill="#76B900"
          d="M10.212 8.976V7.62c.127-.01.256-.017.388-.021 3.596-.117 5.957 3.184 5.957 3.184s-2.548 3.647-5.282 3.647a3.227 3.227 0 01-1.063-.175v-4.109c1.4.174 1.681.812 2.523 2.258l1.873-1.627a4.905 4.905 0 00-3.67-1.846 6.594 6.594 0 00-.729.044m0-4.476v2.025c.13-.01.259-.019.388-.024 5.002-.174 8.261 4.226 8.261 4.226s-3.743 4.69-7.643 4.69c-.338 0-.675-.031-1.007-.092v1.25c.278.038.558.057.838.057 3.629 0 6.253-1.91 8.794-4.169.421.347 2.146 1.193 2.501 1.564-2.416 2.083-8.048 3.763-11.24 3.763-.308 0-.603-.02-.894-.048V19.5H24v-15H10.21zm0 9.756v1.068c-3.356-.616-4.287-4.21-4.287-4.21a7.173 7.173 0 014.287-2.138v1.172h-.005a3.182 3.182 0 00-2.502 1.178s.615 2.276 2.507 2.931m-5.961-3.3c1.436-1.935 3.604-3.148 5.961-3.336V6.523C5.81 6.887 2 10.723 2 10.723s2.158 6.427 8.21 7.015v-1.166C5.77 16 4.25 10.958 4.25 10.958h-.002z"
        />
      </g>
    </svg>
  );
}

export function VercelIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="currentColor" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <g transform="translate(12 12.4) scale(0.96) translate(-12 -10.6)">
        <path d="M12 1.5l10.5 18.2H1.5L12 1.5z" />
      </g>
    </svg>
  );
}

export function GroqIcon({ size = 16, className }: IconProps): JSX.Element {
  const g = useSvgId("grq-g");
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <defs>
        <linearGradient id={g} x1="4" y1="2" x2="20" y2="22" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#FF6B4A" />
          <stop offset="100%" stop-color="#E54325" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(1.06) translate(-12 -12)">
        <path
          fill={`url(#${g})`}
          fill-rule="evenodd"
          d="M12.036 2c-3.853-.035-7 3-7.036 6.781-.035 3.782 3.055 6.872 6.908 6.907h2.42v-2.566h-2.292c-2.407.028-4.38-1.866-4.408-4.23-.029-2.362 1.901-4.298 4.308-4.326h.1c2.407 0 4.358 1.915 4.365 4.278v6.305c0 2.342-1.944 4.25-4.323 4.279a4.375 4.375 0 01-3.033-1.252l-1.851 1.818A7 7 0 0012.029 22h.092c3.803-.056 6.858-3.083 6.879-6.816v-6.5C18.907 4.963 15.817 2 12.036 2z"
        />
      </g>
    </svg>
  );
}

export function FireworksIcon({ size = 16, className }: IconProps): JSX.Element {
  const g = useSvgId("fw-g");
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <defs>
        <linearGradient id={g} x1="2" y1="18" x2="22" y2="5" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#7C3AED" />
          <stop offset="100%" stop-color="#C084FC" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(0.96) translate(-12 -11)">
        <path
          fill={`url(#${g})`}
          fill-rule="evenodd"
          d="M14.8 5l-2.801 6.795L9.195 5H7.397l3.072 7.428a1.64 1.64 0 003.038.002L16.598 5H14.8zm1.196 10.352l5.124-5.244-.699-1.669-5.596 5.739a1.664 1.664 0 00-.343 1.807 1.642 1.642 0 001.516 1.012L16 17l8-.02-.699-1.669-7.303.041h-.002zM2.88 10.104l.699-1.669 5.596 5.739c.468.479.603 1.189.343 1.807a1.643 1.643 0 01-1.516 1.012l-8-.018-.002.002.699-1.669 7.303.042-5.122-5.246z"
        />
      </g>
    </svg>
  );
}

export function TogetherIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <g transform="translate(12 12) scale(0.90) translate(-12.03 -12.7)">
        <path d="M23.197 4.503A6 6 0 0015 2.307a5.973 5.973 0 00-2.995 4.933l5.996.008v.515h-5.996c.039.937.298 1.87.8 2.74a6 6 0 1010.39-6z" fill="#EF2CC1" />
        <path d="M.805 4.5A6 6 0 003 12.697a5.972 5.972 0 005.77.127L5.779 7.627l.446-.257 2.997 5.192A6 6 0 10.804 4.5z" fill="#CAAEF5" />
        <path d="M12 23.894a6 6 0 005.999-6c0-2.13-1.1-3.996-2.775-5.06l-3.005 5.189-.444-.258 2.997-5.192A6 6 0 1012 23.894z" fill="#FC4C02" />
      </g>
    </svg>
  );
}

export function CerebrasIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <g transform="translate(12 12) scale(0.99) translate(-11.6 -12)">
        <path
          clip-rule="evenodd"
          fill="#F15A29"
          fill-rule="evenodd"
          d="M14.121 2.701a9.299 9.299 0 000 18.598V22.7c-5.91 0-10.7-4.791-10.7-10.701S8.21 1.299 14.12 1.299V2.7zm4.752 3.677A7.353 7.353 0 109.42 17.643l-.901 1.074a8.754 8.754 0 01-1.08-12.334 8.755 8.755 0 0112.335-1.08l-.901 1.075zm-2.255.844a5.407 5.407 0 00-5.048 9.563l-.656 1.24a6.81 6.81 0 016.358-12.043l-.654 1.24zM14.12 8.539a3.46 3.46 0 100 6.922v1.402a4.863 4.863 0 010-9.726v1.402z"
        />
        <path
          fill="currentColor"
          d="M15.407 10.836a2.24 2.24 0 00-.51-.409 1.084 1.084 0 00-.544-.152c-.255 0-.483.047-.684.14a1.58 1.58 0 00-.84.912c-.074.203-.11.416-.11.631 0 .218.036.43.11.631a1.594 1.594 0 00.84.913c.2.093.43.14.684.14.216 0 .417-.046.602-.135.188-.09.35-.225.475-.392l.928 1.006c-.14.14-.3.261-.482.363a3.367 3.367 0 01-1.083.38c-.17.026-.317.04-.44.04a3.315 3.315 0 01-1.182-.21 2.825 2.825 0 01-.961-.597 2.816 2.816 0 01-.644-.929 2.987 2.987 0 01-.238-1.21c0-.444.08-.847.238-1.21.15-.35.368-.666.643-.929.278-.261.605-.464.962-.596a3.315 3.315 0 011.182-.21c.355 0 .712.068 1.072.204.361.138.685.36.944.649l-.962.97z"
        />
      </g>
    </svg>
  );
}

export function AntLingIcon({ size = 16, className }: IconProps): JSX.Element {
  const g = useSvgId("ant-g");
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <defs>
        <linearGradient id={g} x1="4" y1="20" x2="20" y2="2" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stop-color="#0066FF" />
          <stop offset="50%" stop-color="#1677FF" />
          <stop offset="100%" stop-color="#04A6FF" />
        </linearGradient>
      </defs>
      <g transform="translate(12 12) scale(0.96) translate(-8.5 -11)">
        <path fill={`url(#${g})`} d="M9.797 6.282a.451.451 0 01-.336-.315 1.019 1.019 0 010-.505c.156-.86.3-1.725.501-2.577.14-.7.42-1.367.823-1.96.305-.431.75-.746 1.262-.89.877-.217 1.24.629.937 1.348-.259.593-.877.914-1.334 1.348-.835.795-1.096 2.14-1.336 3.212a.427.427 0 01-.186.277.437.437 0 01-.331.062z" />
        <path fill={`url(#${g})`} d="M6.334 4.672c.33-.121.682.146.946.297.278.145.587.219.901.214.231.01.466 0 .688.018 4.098.176 7.484 3.22 8.05 7.237.565 4.016-1.852 7.859-5.745 9.134-3.894 1.276-8.153-.38-10.126-3.935A8.339 8.339 0 013.133 7.081c.348-.278.716-.53 1.102-.755a8.404 8.404 0 001.318-.79c.28-.243.45-.742.781-.864zm4.406 2.15c-2.841.003-4.898 2.533-4.628 5.642.27 3.109 2.781 5.641 5.613 5.665 2.832.024 4.932-2.512 4.658-5.644-.273-3.133-2.802-5.666-5.643-5.663zm.357.57a4.707 4.707 0 013.304 1.446 5.703 5.703 0 011.643 3.49 4.841 4.841 0 01-1.141 3.705v.015a3.923 3.923 0 01-2.808 1.303 4.664 4.664 0 01-3.367-1.387 5.678 5.678 0 01-1.71-3.518 4.832 4.832 0 011.14-3.753 3.923 3.923 0 012.813-1.3h.126z" />
        <path fill={`url(#${g})`} d="M2.346 2.054a1.26 1.26 0 01.384-.594.842.842 0 011.165.11c.694.82.169 2.078.142 3.02.013.805.208 1.597.57 2.318.084.134.147.279.186.43a.539.539 0 01-.3.577c-.345.17-.568-.19-.709-.446-.324-.6-.617-1.216-.877-1.846a8.698 8.698 0 01-.618-1.987 7.523 7.523 0 01-.051-.37 3.717 3.717 0 01-.024-.34 2.506 2.506 0 01.132-.872z" />
      </g>
    </svg>
  );
}

export function OpenCodeIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="currentColor" fill-rule="evenodd" class={className} shape-rendering="geometricPrecision" aria-hidden="true">
      <path d="M16 6H8v12h8V6zm4 16H4V2h16v20z" />
    </svg>
  );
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
  const label = monogramText(name, providerId);
  return (
    <span
      class={className ? `brand-icon ${className}` : "brand-icon"}
      style={{
        width: `${size}px`,
        height: `${size}px`,
        borderRadius: `${Math.max(4, Math.round(size * 0.28))}px`,
        background: "color-mix(in srgb, var(--text-primary) 7%, transparent)",
        border: "1px solid var(--border-primary)",
        color: "var(--text-secondary)",
        fontSize: `${Math.max(8, Math.round(size * 0.45))}px`,
        fontWeight: 600,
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

/** Refined dual-half link/unlink icon for Board ↔ AGY conversation binding. */
export function DynamicLinkIcon({
  linked,
  size = 13,
  className,
}: IconProps & { linked: boolean }): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.6"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={`pi-dyn-link${linked ? " is-linked" : " is-unlinked"}${className ? ` ${className}` : ""}`}
      aria-hidden="true"
    >
      <path
        class="pi-link-half-a"
        d="M10.4 13.6a3.9 3.9 0 0 0 5.5 0l2.4-2.4a3.9 3.9 0 0 0-5.5-5.5l-1.35 1.35"
      />
      <path
        class="pi-link-half-b"
        d="M13.6 10.4a3.9 3.9 0 0 0-5.5 0l-2.4 2.4a3.9 3.9 0 0 0 5.5 5.5l1.35-1.35"
      />
    </svg>
  );
}

/** Crisp pin glyph matching AGY pinned conversations. */
export function PinIcon({ size = 11, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.7"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M12 17v5" />
      <path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 1 1 0 0 0 1-1V4a1 1 0 0 0-1-1H8a1 1 0 0 0-1 1v1a1 1 0 0 0 1 1 1 1 0 0 1 1 1z" />
    </svg>
  );
}

/** Compact circular refresh glyph for real-time AGY list sync. */
export function RefreshIcon({ size = 12, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.7"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M21 12a9 9 0 1 1-2.64-6.36" />
      <path d="M21 3v5h-5" />
    </svg>
  );
}

export function ArchiveIcon({ size = 15, className }: IconProps): JSX.Element {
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
      <rect x="2" y="4" width="20" height="5" rx="1.5" />
      <path d="M4 9v9a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9" />
      <path d="M10 13h4" />
    </svg>
  );
}

export function ExportIcon({ size = 15, className }: IconProps): JSX.Element {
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
      <path d="M12 3v12" />
      <path d="m7 8 5-5 5 5" />
      <path d="M5 14v5a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-5" />
    </svg>
  );
}

export function FanoutIcon({ size = 15, className }: IconProps): JSX.Element {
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
      <circle cx="5" cy="12" r="2.2" />
      <circle cx="19" cy="5.5" r="2.2" />
      <circle cx="19" cy="12" r="2.2" />
      <circle cx="19" cy="18.5" r="2.2" />
      <path d="M7.2 12H16.8" />
      <path d="M7 10.8 16.9 6.3" />
      <path d="M7 13.2 16.9 17.7" />
    </svg>
  );
}

export function RetryIcon({ size = 14, className }: IconProps): JSX.Element {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="1.8"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={className}
      aria-hidden="true"
    >
      <path d="M3 12a9 9 0 0 1 15.3-6.4L21 8" />
      <path d="M21 3v5h-5" />
      <path d="M21 12a9 9 0 0 1-15.3 6.4L3 16" />
      <path d="M8 16H3v5" />
    </svg>
  );
}
