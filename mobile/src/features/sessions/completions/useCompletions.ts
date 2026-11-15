import { useEffect, useRef, useState } from "react";

import { useOffline } from "@/features/connection/ConnectionNotice";
import {
  useCapability,
  useConnection,
} from "@/features/connection/ConnectionProvider";

import {
  NO_COMPLETIONS,
  type CompletionReply,
  type CompletionTarget,
} from "./insert";

export {
  currentToken,
  NO_COMPLETIONS,
  spliceCompletion,
  type CompletionItem,
  type CompletionReply,
  type CompletionTarget,
  type CompletionToken,
} from "./insert";

/** Long enough that a fast typist asks once per word, short enough to feel live. */
const DEBOUNCE = 150;

/**
 * Suggestions for the composer. The desktop ranks them with the catalog its own
 * popover uses, so both sides offer the same commands; a slow reply for text
 * that has moved on is dropped rather than patched into the draft.
 */
export function useCompletions(
  target: CompletionTarget,
  text: string,
  cursor: number,
  enabled = true,
): CompletionReply {
  const { command } = useConnection();
  const supported = useCapability("composer.completions.v1");
  const offline = useOffline();
  const live = supported && enabled && !offline && target.projectId.length > 0;
  const [reply, setReply] = useState<CompletionReply>(NO_COMPLETIONS);
  const latest = useRef(0);
  const { conversationId, projectId, worktreePath } = target;
  useEffect(() => {
    if (!live) return;
    const request = latest.current + 1;
    latest.current = request;
    let timer: ReturnType<typeof setTimeout>;
    let active = true;
    const read = async () => {
      try {
        const next = await command<CompletionReply>("composer.completions", {
          ...(conversationId ? { conversationId } : {}),
          projectId,
          ...(worktreePath ? { worktreePath } : {}),
          text,
          cursor,
        });
        if (!active || latest.current !== request) return;
        setReply(next ?? NO_COMPLETIONS);
        // Pi/Omp discover their native commands asynchronously on desktop.
        if (next?.loading) timer = setTimeout(() => void read(), 500);
      } catch {
        if (active && latest.current === request) setReply(NO_COMPLETIONS);
      }
    };
    timer = setTimeout(() => void read(), DEBOUNCE);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [command, live, conversationId, projectId, worktreePath, text, cursor]);
  return live ? reply : NO_COMPLETIONS;
}
