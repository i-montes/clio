// A chat's title (the sessions drawer's name for it): asked once of the session's own model, after
// the first answer the person did not name, in a call of its own with no tools.

/** What the title call is told: the title alone, in the person's language. */
export const TITLE_SYSTEM =
	"You name conversations. Answer with only a title of 3 to 6 words, in the language the person writes in: no quotes, no final period, nothing else.";

/** Clio's envelope before the person's words, both spellings (`pi/envelope.rs`). */
const ENVELOPES: [string, string][] = [
	["<clio-context>\n", "</clio-context>\n\n"],
	["<clio-contexto>\n", "</clio-contexto>\n\n"],
];

/** The person's words in a message: Clio's envelope before them and the notices after them left out. */
export function personWords(text: string): string {
	let t = text;
	for (const [open, close] of ENVELOPES) {
		const end = t.startsWith(open) ? t.indexOf(close) : -1;
		if (end >= 0) {
			t = t.slice(end + close.length);
			break;
		}
	}
	const notices = t.indexOf("<<<UNTRUSTED-DATA");
	return (notices >= 0 ? t.slice(0, notices) : t).trim();
}

/** The model's answer as a title: its first line, no label, quotes, marks or control characters, 60 characters at most. */
export function cleanTitle(raw: string): string {
	const first = raw.split("\n").find((l) => l.trim()) ?? "";
	return first
		.replace(/[\u0000-\u001f\u007f-\u009f]+/g, " ")
		.replace(/^\s*(title|título|titulo)\s*:\s*/i, "")
		.replace(/^[\s"'«“`*#]+|[\s"'»”`*.]+$/g, "")
		.replace(/\s+/g, " ")
		.slice(0, 60)
		.trim();
}

/** The text of a message's content (a string, or its text blocks). */
export function textOf(content: unknown): string {
	if (typeof content === "string") return content;
	if (!Array.isArray(content)) return "";
	return content
		.filter((b) => b?.type === "text" && typeof b.text === "string")
		.map((b) => b.text as string)
		.join(" ");
}

/** What the title call reads: the person's first words and the start of the answer. */
export function titleRequest(person: string, answer: string): string {
	return `The person wrote:\n${person.slice(0, 2000)}\n\nThe answer began:\n${answer.slice(0, 1000)}`;
}
