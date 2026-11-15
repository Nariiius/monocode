/** A slash or @ token the desktop found at the caret, in UTF-16 units. */
export type CompletionToken = {
  trigger: "/" | "@";
  query: string;
  start: number;
  end: number;
};

export type CompletionItem = {
  kind: "command" | "skill" | "file" | "folder" | "session" | "note";
  label: string;
  detail: string;
  /** What replaces the token, trailing space included. */
  insertion: string;
  mode: string | null;
};

export type CompletionReply = {
  token: CompletionToken | null;
  items: CompletionItem[];
  revision: string;
  truncated: boolean;
  loading?: boolean;
};

export type CompletionTarget = {
  conversationId?: string;
  projectId: string;
  worktreePath?: string;
};

export const NO_COMPLETIONS: CompletionReply = {
  token: null,
  items: [],
  revision: "none",
  truncated: false,
};

/**
 * The answer only applies to the text it was ranked against: once the token has
 * moved, the list must not splice an old range into a new draft.
 */
export function currentToken(
  text: string,
  reply: CompletionReply,
): CompletionToken | null {
  const token = reply.token;
  if (!token) return null;
  if (token.end < token.start || token.end > text.length) return null;
  const literal = `${token.trigger}${token.query}`;
  return text.slice(token.start, token.end) === literal ? token : null;
}

/** Replaces `[start, end)` with the insertion and says where the caret goes. */
export function spliceCompletion(
  text: string,
  token: Pick<CompletionToken, "start" | "end">,
  insertion: string,
): { text: string; cursor: number } {
  const start = Math.max(0, Math.min(token.start, text.length));
  const end = Math.max(start, Math.min(token.end, text.length));
  const next = text.slice(0, start) + insertion + text.slice(end);
  return { text: next, cursor: start + insertion.length };
}
