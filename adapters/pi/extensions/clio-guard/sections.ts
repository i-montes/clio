// Pi (1.9.1 and later) puts a `model` section between `skills` and `cwd`. The Claude bridge
// (pi-claude-agent-sdk 0.12.1) does not know it: when it replays the transcript it ranks `model`
// with the extensions' sections, after `cwd`, so the prompt it looks up never matches the one it
// recorded and every turn fails with «prompt-capture: no capture for this N-char system prompt».
// shortcut: folding `model` into `cwd` gives the bridge the same text in its own order; drop this
// when the bridge ranks `model` before `cwd`.

type Message = { role: string; sections?: Record<string, string | null> };

/** `messages` with every system message's `model` section folded into its `cwd`. */
export function foldModelIntoCwd<M extends Message>(messages: M[]): M[] {
	let model: string | null = null;
	let cwd: string | null = null;
	return messages.map((m) => {
		const s = m.role === "system" ? m.sections : undefined;
		if (!s || !("model" in s || "cwd" in s)) return m;
		if ("model" in s) model = s.model ?? null;
		if ("cwd" in s) cwd = s.cwd ?? null;
		const { model: _, ...rest } = s;
		// pi joins sections with a blank line, and `model` always comes right before `cwd`.
		const both = [model, cwd].filter((t) => t).join("\n\n");
		return { ...m, sections: { ...rest, cwd: both || null } };
	});
}
