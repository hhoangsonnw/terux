import { directory as iconDirectory } from "virtual:terax-file-icon-dir";
import {
  peekFileIconUrl,
  peekFolderIconUrl,
  subscribeFileIcons,
} from "@/core/file-icons/iconResolver";
import { cn } from "@/core/utils";
import type { JSX } from "@solidjs/web";
import { createSignal, omit, onSettled, Show, untrack } from "solid-js";

type ImageProps = Omit<JSX.IntrinsicElements["img"], "src" | "alt">;

const NATIVE_ICONS_KEY = "terax.experimental.native-icons";

function isNativeIconsEnabled(): boolean {
  try {
    return localStorage.getItem(NATIVE_ICONS_KEY) !== "off";
  } catch {
    return true;
  }
}

function forwardOnError(
  onError: ImageProps["onError"],
  event: Parameters<JSX.EventHandler<HTMLImageElement, ErrorEvent>>[0],
) {
  if (typeof onError === "function") onError(event);
  else onError?.[0](onError[1], event);
}

function PreResolvedIcon(
  props: ImageProps & { slug: string; fallback?: boolean },
) {
  const rest = omit(props, "slug", "fallback", "class", "onError");
  const src = () => `${iconDirectory}${props.slug}.svg`;
  return (
    <img
      {...rest}
      src={src()}
      alt=""
      class={props.class}
      onError={(event) => {
        const image = event.currentTarget;
        const current = src();
        if (props.fallback && image.dataset.fallback !== current) {
          image.dataset.fallback = current;
          image.src = `${iconDirectory}file.svg`;
        }
        forwardOnError(props.onError, event);
      }}
    />
  );
}

function IconSlot(
  props: ImageProps & { resolve: () => string; fallback?: boolean },
) {
  const [revision, setRevision] = createSignal(0);
  const fade = untrack(() => !props.resolve());
  const url = () => {
    revision();
    return props.resolve();
  };
  const rest = omit(props, "resolve", "fallback", "class", "onError");
  const length = (size: ImageProps["width"]) =>
    typeof size === "number"
      ? `${size}px`
      : typeof size === "string"
        ? size
        : undefined;

  onSettled(() => {
    const unsubscribe = subscribeFileIcons(() =>
      setRevision((value) => value + 1),
    );
    setRevision((value) => value + 1);
    return unsubscribe;
  });

  return (
    <Show
      when={url()}
      fallback={
        <span
          aria-hidden="true"
          class={cn("block", props.class)}
          style={{ width: length(props.width), height: length(props.height) }}
        />
      }
    >
      {(src) => (
        <img
          {...rest}
          src={src()}
          alt=""
          class={cn(props.class, fade && "terax-icon-in")}
          onError={(event) => {
            const image = event.currentTarget;
            if (props.fallback && image.dataset.fallback !== src()) {
              image.dataset.fallback = src();
              image.src = peekFileIconUrl("dummy.txt");
            }
            forwardOnError(props.onError, event);
          }}
        />
      )}
    </Show>
  );
}

export function FileIcon(
  props: ImageProps & { name: string; icon?: string | null },
) {
  const rest = omit(props, "name", "icon");
  return (
    <Show
      when={
        props.icon && isNativeIconsEnabled() ? props.icon : undefined
      }
      fallback={
        <IconSlot
          {...rest}
          resolve={() => peekFileIconUrl(props.name)}
          fallback
        />
      }
    >
      {(slug) => <PreResolvedIcon {...rest} slug={slug()} fallback />}
    </Show>
  );
}

export function FolderIcon(
  props: ImageProps & {
    name: string;
    expanded?: boolean;
    icon?: string | null;
  },
) {
  const rest = omit(props, "name", "expanded", "icon");
  return (
    <Show
      when={
        props.icon && isNativeIconsEnabled() ? props.icon : undefined
      }
      fallback={
        <IconSlot
          {...rest}
          resolve={() => peekFolderIconUrl(props.name, !!props.expanded)}
        />
      }
    >
      {(slug) => <PreResolvedIcon {...rest} slug={slug()} />}
    </Show>
  );
}
