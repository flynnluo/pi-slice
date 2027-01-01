import type { JSX } from "preact";
import { AntigravityHubIcon, BrandIcon, ChevronIcon, StatusLed } from "../icons";
import type { LiveActivityKind, NodeStatus, ProviderBrand } from "../types";

export interface CardStackLayerPreview {
  nodeId: string;
  engine?: "pi" | "agy_native";
  brand?: ProviderBrand;
  title: string;
  status?: NodeStatus;
  activityKind?: LiveActivityKind | null;
}

export interface CardStackDeckProps {
  variant: "card" | "topo" | "global";
  count: number;
  leadTitle: string;
  leadSub?: string | null;
  leadPreview?: string | null;
  leadType?: string | null;
  leadTime?: string | null;
  leadBrand?: ProviderBrand;
  leadIsNative?: boolean;
  hasActive?: boolean;
  /** Controls LED visibility independently of active border highlight (defaults to `hasActive`). */
  showLed?: boolean;
  leadStatus?: NodeStatus;
  leadActivityKind?: LiveActivityKind | null;
  /** Up to 3 stacked items (layer 0 = front, layers 1..2 = peeking right cards). */
  layers?: CardStackLayerPreview[];
  /** When true, show compact chip row of brands (for generic Topology overflow stacks). */
  genericOverflow?: boolean;
  /** Used in Topology absolute positioning & hover dimming. */
  style?: JSX.CSSProperties;
  className?: string;
  title?: string;
  ariaLabel?: string;
  onClick: (e: MouseEvent) => void;
  onMouseEnter?: () => void;
  onMouseLeave?: () => void;
}

/**
 * Shared left-to-right horizontal cascading skeuomorphic card stack (max 3 physical layers).
 * Layer 0 sits flush left; layers 1..2 peek out to the right inside the exact slot width.
 */
export function CardStackDeck({
  variant,
  count,
  leadTitle,
  leadSub = null,
  leadPreview = null,
  leadType = null,
  leadTime = null,
  leadBrand = "other",
  leadIsNative = true,
  hasActive = false,
  showLed,
  leadStatus,
  leadActivityKind = null,
  layers = [],
  genericOverflow = false,
  style,
  className,
  title,
  ariaLabel,
  onClick,
  onMouseEnter,
  onMouseLeave,
}: CardStackDeckProps): JSX.Element {
  const layerCount = Math.max(1, Math.min(3, count));
  const extraCount = Math.max(0, count - 1);
  const renderLed = showLed ?? hasActive;
  const back1 = layerCount >= 2 ? (layers[1] ?? null) : null;
  const back2 = layerCount >= 3 ? (layers[2] ?? null) : null;

  const isCard = variant === "card";
  const isTopo = variant === "topo";
  const iconSize = isCard ? 16 : 15;
  const previewChips = genericOverflow ? layers.slice(0, 4) : [];

  const renderLeadIcon = () =>
    leadIsNative ? (
      <AntigravityHubIcon size={iconSize} className="pi-deck-icon" />
    ) : (
      <BrandIcon brand={leadBrand} size={iconSize} className="pi-deck-icon" />
    );

  return (
    <button
      type="button"
      class={`pi-deck-stack is-variant-${variant}${leadIsNative && !genericOverflow ? " is-native-deck" : ""}${hasActive ? " is-active" : ""}${className ? ` ${className}` : ""}`}
      style={{
        ...style,
        "--deck-layers": String(layerCount),
      } as JSX.CSSProperties}
      aria-expanded={false}
      aria-label={ariaLabel || title || `Expand ${count} stacked agents`}
      title={title || `Expand ${count} stacked agents`}
      onClick={onClick}
      onMouseEnter={onMouseEnter}
      onMouseLeave={onMouseLeave}
    >
      {layerCount >= 3 ? (
        <span
          class="pi-deck-back is-layer-2"
          aria-hidden="true"
          data-status={back2?.status}
        />
      ) : null}
      {layerCount >= 2 ? (
        <span
          class="pi-deck-back is-layer-1"
          aria-hidden="true"
          data-status={back1?.status}
        />
      ) : null}

      <span class="pi-deck-front">
        {isCard ? (() => {
          const distinctSub =
            leadSub && (!leadType || leadSub.trim().toLowerCase() !== leadType.trim().toLowerCase())
              ? leadSub
              : null;
          return (
          <>
            <span class="pi-deck-card-row1">
              {renderLeadIcon()}
              <span class="pi-deck-title">{leadTitle}</span>
              {renderLed && leadStatus ? (
                <StatusLed
                  status={leadStatus}
                  activityKind={leadActivityKind}
                  isNative={leadIsNative}
                  size="sm"
                />
              ) : null}
              <span class="pi-deck-badge">{leadIsNative ? `${count}` : `+${count}`}</span>
              {leadType ? <span class="pi-deck-pill">{leadType}</span> : null}
              <span class="pi-deck-spacer" />
              {leadTime ? <span class="pi-deck-time">{leadTime}</span> : null}
              <ChevronIcon size={12} direction="down" className="pi-deck-chev" />
            </span>
            <span class="pi-deck-card-row2">
              {distinctSub ? <span class="pi-deck-sub">{distinctSub}</span> : null}
              {extraCount > 0 ? (
                <span class="pi-deck-more">
                  {distinctSub ? "· " : ""}+{extraCount} stacked
                </span>
              ) : null}
            </span>
            {leadPreview ? (
              <span class="pi-deck-preview">{leadPreview}</span>
            ) : null}
          </>
          );
        })() : genericOverflow ? (
          <>
            <span class="pi-deck-overflow-chips">
              {previewChips.map((item) => (
                <span key={item.nodeId} class="pi-deck-chip">
                  {item.engine === "agy_native" ? (
                    <AntigravityHubIcon size={13} />
                  ) : (
                    <BrandIcon brand={item.brand ?? "other"} size={13} />
                  )}
                </span>
              ))}
            </span>
            <span class="pi-deck-body">
              <span class="pi-deck-row1">
                <span class="pi-deck-title">+{count} more</span>
              </span>
            </span>
            {hasActive ? (
              <StatusLed status="running" activityKind="thinking" size="sm" />
            ) : null}
            <ChevronIcon size={12} direction="down" className="pi-deck-chev" />
          </>
        ) : (
          <>
            {renderLeadIcon()}
            <span class="pi-deck-body">
              <span class="pi-deck-row1">
                <span class="pi-deck-title">{leadTitle}</span>
                <span class="pi-deck-badge">{isTopo || variant === "global" ? `${count}` : `+${count}`}</span>
              </span>
              <span class="pi-deck-row2">
                <span class="pi-deck-sub">
                  {leadSub || (leadType ? leadType : "Native")}
                </span>
                {extraCount > 0 ? (
                  <span class="pi-deck-more">· +{extraCount}</span>
                ) : null}
              </span>
            </span>
            {renderLed && leadStatus ? (
              <StatusLed
                status={leadStatus}
                activityKind={leadActivityKind}
                isNative={leadIsNative}
                size="sm"
              />
            ) : null}
            <ChevronIcon size={12} direction="down" className="pi-deck-chev" />
          </>
        )}
      </span>
    </button>
  );
}
