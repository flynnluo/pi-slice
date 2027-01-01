import { useRef, useState } from "preact/hooks";
import { AntigravityHubIcon, ChevronIcon, DirectHubIcon } from "../icons";
import { MarkdownBlock } from "./MarkdownBlock";

export type PromptOriginKind = "agy" | "direct" | "node" | "prompt";

export interface PromptOriginHeaderProps {
  origin: PromptOriginKind;
  timeLabel?: string;
}

export function PromptOriginHeader({ origin, timeLabel }: PromptOriginHeaderProps) {
  return (
    <div class="dv-brief-head">
      <span class="dv-brief-origin">
        {origin === "agy" ? (
          <AntigravityHubIcon size={12} />
        ) : origin === "direct" ? (
          <DirectHubIcon size={12} />
        ) : null}
        <span>{origin === "node" ? "Relay" : "Prompt"}</span>
      </span>
      {timeLabel ? <span class="dv-brief-time">{timeLabel}</span> : null}
    </div>
  );
}

export interface UserPromptBodyProps {
  text: string;
  cwd: string;
}

export function UserPromptBody({ text, cwd }: UserPromptBodyProps) {
  const lineCount = text.split("\n").length;
  const isLong = lineCount > 7 || text.length > 380;
  const [expanded, setExpanded] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);

  if (!isLong) {
    return <MarkdownBlock text={text} cwd={cwd} />;
  }

  const handleToggle = () => {
    const next = !expanded;
    setExpanded(next);
    if (!next) {
      requestAnimationFrame(() => {
        const card = rootRef.current?.closest<HTMLElement>(".dv-item-user, .hs-msg-user, .dv-empty-brief");
        card?.scrollIntoView({ block: "nearest", behavior: "smooth" });
      });
    }
  };

  return (
    <div
      ref={rootRef}
      class={`dv-user-prompt${expanded ? " is-expanded" : " is-clamped"}`}
    >
      <div class="dv-user-prompt-inner">
        <MarkdownBlock text={text} cwd={cwd} />
      </div>
      <div class="dv-user-prompt-bar">
        <button
          type="button"
          class="dv-user-prompt-toggle"
          aria-expanded={expanded}
          onClick={handleToggle}
        >
          <span>{expanded ? "Collapse prompt" : `Show full prompt (${lineCount} lines)`}</span>
          <ChevronIcon size={12} direction={expanded ? "up" : "down"} />
        </button>
      </div>
    </div>
  );
}
