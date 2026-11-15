export type HistoryReply = {
  sessionId: string;
  result?: "rewound" | "branched" | "forked";
};
type Command = <T>(method: string, params: object, id?: string) => Promise<T>;

/** A lost reply and each pending poll retain the original command identity. */
export function createHistoryMutator(command: Command, nextId: () => string) {
  const pending = new Map<string, string>();
  return async (method: string, params: object): Promise<HistoryReply> => {
    const signature = JSON.stringify([method, params]);
    const id = pending.get(signature) ?? nextId();
    pending.set(signature, id);
    const started = Date.now();
    for (;;) {
      const reply = await command<HistoryReply & { pending?: boolean }>(
        method,
        params,
        id,
      );
      if (reply.pending) {
        if (Date.now() - started >= 90_000)
          throw new Error(
            "Still working on your desktop. Try again to check the original operation.",
          );
        await new Promise((resolve) => setTimeout(resolve, 1000));
        continue;
      }
      pending.delete(signature);
      return reply;
    }
  };
}
