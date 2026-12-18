import { createUniqueId, Match, Switch } from "solid-js";
import { canonicalAgentId } from "./agentTree";

export type AgentBrandIconProps = {
  agentId: string;
  size?: number;
  class?: string;
};

type MonogramBadge = {
  letter: string;
  bg: string;
  fg: string;
};

const MONOGRAM_BADGES: Readonly<Record<string, MonogramBadge>> = {
  goose: { letter: "G", bg: "#0EA5E9", fg: "#F8FAFC" },
  amp: { letter: "A", bg: "#F97316", fg: "#FFF7ED" },
  droid: { letter: "D", bg: "#22C55E", fg: "#F0FDF4" },
  kiro: { letter: "K", bg: "#A855F7", fg: "#FAF5FF" },
  crush: { letter: "C", bg: "#EC4899", fg: "#FDF2F8" },
  cline: { letter: "L", bg: "#14B8A6", fg: "#F0FDFA" },
  auggie: { letter: "U", bg: "#6366F1", fg: "#EEF2FF" },
  kimi: { letter: "M", bg: "#3B82F6", fg: "#EFF6FF" },
  openhands: { letter: "O", bg: "#F59E0B", fg: "#FFFBEB" },
  plandex: { letter: "P", bg: "#8B5CF6", fg: "#F5F3FF" },
  kilocode: { letter: "X", bg: "#EAB308", fg: "#1C1917" },
};

const CLAUDE_ANGLES = [0, 30, 60, 90, 120, 150, 180, 210, 240, 270, 300, 330];

export function AgentBrandIcon(props: AgentBrandIconProps) {
  const id = () => canonicalAgentId(props.agentId);
  const size = () => props.size ?? 14;
  const gradId = createUniqueId();
  const monogram = () => MONOGRAM_BADGES[id()];

  return (
    <Switch
      fallback={
        <svg
          aria-hidden="true"
          data-agent={id()}
          width={size()}
          height={size()}
          viewBox="0 0 24 24"
          fill="none"
          class={["shrink-0 text-muted-foreground", props.class]}
        >
          <rect
            x="2.5"
            y="4"
            width="19"
            height="16"
            rx="3.5"
            stroke="currentColor"
            stroke-width="1.8"
          />
          <path
            d="M7.5 9.5L10.5 12L7.5 14.5M12.5 14.5H16.5"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
          />
        </svg>
      }
    >
      <Match when={id() === "claude"}>
        <svg
          aria-hidden="true"
          data-agent="claude"
          width={size()}
          height={size()}
          viewBox="0 0 24 24"
          fill="none"
          class={["shrink-0", props.class]}
        >
          {CLAUDE_ANGLES.map((deg, idx) => (
            <line
              x1="12"
              y1="12"
              x2="12"
              y2={idx % 2 === 0 ? "2.6" : "4.2"}
              stroke="#D97757"
              stroke-width="2"
              stroke-linecap="round"
              transform={`rotate(${deg} 12 12)`}
            />
          ))}
        </svg>
      </Match>

      <Match when={id() === "agy"}>
        <svg
          aria-hidden="true"
          data-agent="agy"
          width={size()}
          height={size()}
          viewBox="0 0 24 24"
          fill="none"
          class={["shrink-0", props.class]}
        >
          <defs>
            <linearGradient
              id={`agy-${gradId}`}
              x1="4"
              y1="20"
              x2="20"
              y2="6"
              gradientUnits="userSpaceOnUse"
            >
              <stop offset="0%" stop-color="#3B82F6" />
              <stop offset="32%" stop-color="#22D3EE" />
              <stop offset="56%" stop-color="#FACC15" />
              <stop offset="80%" stop-color="#F97316" />
              <stop offset="100%" stop-color="#60A5FA" />
            </linearGradient>
          </defs>
          <path
            d="M12 2.4C10.5 6.3 7.8 14.2 4.3 19.6C3.7 20.5 4.6 21.5 5.5 21C8.3 19.5 10.2 15.6 12 11.4C13.8 15.6 15.7 19.5 18.5 21C19.4 21.5 20.3 20.5 19.7 19.6C16.2 14.2 13.5 6.3 12 2.4Z"
            fill={`url(#agy-${gradId})`}
          />
        </svg>
      </Match>

      <Match when={id() === "codex"}>
        <svg
          aria-hidden="true"
          data-agent="codex"
          width={size()}
          height={size()}
          viewBox="0 0 24 24"
          fill="none"
          class={["shrink-0", props.class]}
        >
          <circle
            cx="12"
            cy="12"
            r="9.2"
            stroke="#10A37F"
            stroke-width="1.6"
            stroke-opacity="0.35"
          />
          <path
            d="M16.2 8.7A4.2 4.2 0 0 0 9.6 7.5L13.5 9.8V14.2L9.6 12V7.5M7.8 15.3A4.2 4.2 0 0 0 14.4 16.5L10.5 14.2V9.8L14.4 12V16.5M8.8 10.5L12 8.7L15.2 10.5V13.5L12 15.3L8.8 13.5Z"
            stroke="#10A37F"
            stroke-width="1.5"
            stroke-linecap="round"
            stroke-linejoin="round"
          />
        </svg>
      </Match>

      <Match when={id() === "gemini"}>
        <svg
          aria-hidden="true"
          data-agent="gemini"
          width={size()}
          height={size()}
          viewBox="0 0 24 24"
          fill="none"
          class={["shrink-0", props.class]}
        >
          <defs>
            <linearGradient
              id={`gem-${gradId}`}
              x1="3"
              y1="3"
              x2="21"
              y2="21"
              gradientUnits="userSpaceOnUse"
            >
              <stop offset="0%" stop-color="#60A5FA" />
              <stop offset="55%" stop-color="#818CF8" />
              <stop offset="100%" stop-color="#C084FC" />
            </linearGradient>
          </defs>
          <path
            d="M12 2.2C12.7 8.4 15.6 11.3 21.8 12C15.6 12.7 12.7 15.6 12 21.8C11.3 15.6 8.4 12.7 2.2 12C8.4 11.3 11.3 8.4 12 2.2Z"
            fill={`url(#gem-${gradId})`}
          />
        </svg>
      </Match>

      <Match when={id() === "cursor"}>
        <svg
          aria-hidden="true"
          data-agent="cursor"
          width={size()}
          height={size()}
          viewBox="0 0 24 24"
          fill="none"
          class={["shrink-0", props.class]}
        >
          <path
            d="M12 2.5L20 7.1V16.9L12 21.5L4 16.9V7.1L12 2.5Z"
            fill="#1E293B"
            stroke="#38BDF8"
            stroke-width="1.6"
            stroke-linejoin="round"
          />
          <path d="M12 2.5L20 7.1L12 11.7L4 7.1L12 2.5Z" fill="#38BDF8" />
          <path
            d="M12 11.7V21.5L20 16.9V7.1L12 11.7Z"
            fill="#0284C7"
            fill-opacity="0.7"
          />
        </svg>
      </Match>

      <Match when={id() === "opencode"}>
        <svg
          aria-hidden="true"
          data-agent="opencode"
          width={size()}
          height={size()}
          viewBox="0 0 24 24"
          fill="none"
          class={["shrink-0", props.class]}
        >
          <rect
            x="3"
            y="4"
            width="18"
            height="16"
            rx="3.5"
            fill="#1D4ED8"
            fill-opacity="0.22"
            stroke="#60A5FA"
            stroke-width="1.7"
          />
          <path
            d="M8.5 9.5L11.5 12L8.5 14.5M12.5 14.5H15.5"
            stroke="#93C5FD"
            stroke-width="1.9"
            stroke-linecap="round"
            stroke-linejoin="round"
          />
        </svg>
      </Match>

      <Match when={id() === "qwen"}>
        <svg
          aria-hidden="true"
          data-agent="qwen"
          width={size()}
          height={size()}
          viewBox="0 0 24 24"
          fill="none"
          class={["shrink-0", props.class]}
        >
          <circle
            cx="11.5"
            cy="11.5"
            r="7"
            stroke="#818CF8"
            stroke-width="2.1"
          />
          <path
            d="M14.5 14.5L20 20"
            stroke="#A5B4FC"
            stroke-width="2.2"
            stroke-linecap="round"
          />
          <circle cx="11.5" cy="11.5" r="2.2" fill="#818CF8" />
        </svg>
      </Match>

      <Match when={id() === "copilot"}>
        <svg
          aria-hidden="true"
          data-agent="copilot"
          width={size()}
          height={size()}
          viewBox="0 0 24 24"
          fill="none"
          class={["shrink-0", props.class]}
        >
          <path
            d="M5 10.5C5 7.2 8.1 5 12 5C15.9 5 19 7.2 19 10.5V15.5C19 17.4 17.4 19 15.5 19H8.5C6.6 19 5 17.4 5 15.5V10.5Z"
            stroke="#A78BFA"
            stroke-width="1.8"
          />
          <rect x="7.5" y="10" width="3.5" height="4" rx="1.2" fill="#C4B5FD" />
          <rect x="13" y="10" width="3.5" height="4" rx="1.2" fill="#C4B5FD" />
        </svg>
      </Match>

      <Match when={id() === "pi"}>
        <svg
          aria-hidden="true"
          data-agent="pi"
          width={size()}
          height={size()}
          viewBox="0 0 800 800"
          class={["shrink-0", props.class]}
        >
          <path
            fill="#F472B6"
            fill-rule="evenodd"
            d="M165.29 165.29H517.36V400H400V634.72H282.65V400H165.29ZM282.65 282.65V400H400V282.65Z"
          />
          <path fill="#F472B6" d="M517.36 400H634.72V634.72H517.36Z" />
        </svg>
      </Match>

      <Match when={id() === "grok"}>
        <svg
          aria-hidden="true"
          data-agent="grok"
          width={size()}
          height={size()}
          viewBox="0 0 24 24"
          fill="none"
          class={["shrink-0", props.class]}
        >
          <circle cx="12" cy="12" r="8.2" stroke="#E2E8F0" stroke-width="1.8" />
          <path
            d="M6.5 17.5L17.5 6.5"
            stroke="#E2E8F0"
            stroke-width="2"
            stroke-linecap="round"
          />
        </svg>
      </Match>

      <Match when={id() === "aider"}>
        <svg
          aria-hidden="true"
          data-agent="aider"
          width={size()}
          height={size()}
          viewBox="0 0 24 24"
          fill="none"
          class={["shrink-0", props.class]}
        >
          <path
            d="M12 3.2L19.8 18.8H4.2L12 3.2Z"
            stroke="#34D399"
            stroke-width="2"
            stroke-linejoin="round"
          />
          <path
            d="M9 14.5H15"
            stroke="#34D399"
            stroke-width="2"
            stroke-linecap="round"
          />
        </svg>
      </Match>

      <Match when={monogram()}>
        {(badge) => (
          <svg
            aria-hidden="true"
            data-agent={id()}
            width={size()}
            height={size()}
            viewBox="0 0 24 24"
            class={["shrink-0", props.class]}
          >
            <rect
              x="2.5"
              y="2.5"
              width="19"
              height="19"
              rx="5"
              fill={badge().bg}
            />
            <text
              x="12"
              y="16"
              text-anchor="middle"
              fill={badge().fg}
              font-size="12"
              font-weight="700"
              font-family="ui-sans-serif, system-ui, sans-serif"
            >
              {badge().letter}
            </text>
          </svg>
        )}
      </Match>
    </Switch>
  );
}
