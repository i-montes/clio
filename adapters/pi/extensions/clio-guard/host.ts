// The client of the tool host (crates/clio-toolhost): one connection per call, one JSON line each
// way, a time limit, and a failure that always means "the tool failed".

import { createConnection } from "node:net";

export interface HostResponse {
	id: string;
	ok: boolean;
	content: string;
	// eslint-disable-next-line @typescript-eslint/no-explicit-any
	data: Record<string, any>;
	decision: { outcome: string; rule: string; reason: string };
	tainted: boolean;
	external: boolean;
}

const MAX_RESPONSE = 8 * 1024 * 1024;

export function callHost(
	socket: string,
	request: Record<string, unknown>,
	/** `undefined`: no time limit (a host command the model gave none); an abort still ends it. */
	timeoutMs: number | undefined,
	signal: AbortSignal | undefined,
): Promise<HostResponse> {
	return new Promise((resolve, reject) => {
		let sent = false;
		let done = false;
		const chunks: Buffer[] = [];
		let size = 0;
		const conn = createConnection(socket);
		const finish = (err: Error | undefined, value?: HostResponse) => {
			if (done) return;
			done = true;
			clearTimeout(timer);
			signal?.removeEventListener("abort", onAbort);
			conn.destroy();
			if (err) reject(err);
			else resolve(value as HostResponse);
		};
		const unknown = (why: string) =>
			new Error(`the tool host ${why}; the call may or may not have run, check before repeating it`);
		// The limit counts while the call runs, not while it waits in line behind another one:
		// the host says `queued: true` when it waits and `queued: false` when it starts.
		const start = () => (timeoutMs === undefined ? undefined : setTimeout(() => finish(unknown(`did not answer in ${timeoutMs} ms`)), timeoutMs));
		let timer = start();
		const onAbort = () => finish(new Error("the call was aborted"));
		signal?.addEventListener("abort", onAbort, { once: true });
		conn.on("connect", () => {
			sent = true;
			conn.write(JSON.stringify({ ...request, queue: true }) + "\n");
		});
		conn.on("data", (d: Buffer) => {
			chunks.push(d);
			size += d.length;
			if (size > MAX_RESPONSE) return finish(unknown("sent an answer that is too large"));
			let buf = Buffer.concat(chunks.splice(0));
			for (let nl = buf.indexOf(10); nl >= 0 && !done; nl = buf.indexOf(10)) {
				const line = buf.subarray(0, nl).toString("utf8");
				buf = buf.subarray(nl + 1);
				try {
					const r = JSON.parse(line) as HostResponse & { queued?: unknown };
					if (r.id === request.id && typeof r.queued === "boolean" && r.ok === undefined) {
						clearTimeout(timer);
						timer = r.queued ? undefined : start();
						continue;
					}
					if (typeof r.ok !== "boolean" || typeof r.content !== "string" || r.id !== request.id) {
						return finish(unknown("sent an answer that does not match the request"));
					}
					r.data = r.data && typeof r.data === "object" ? r.data : {};
					return finish(undefined, r);
				} catch {
					return finish(unknown("sent an answer that is not valid JSON"));
				}
			}
			chunks.push(buf);
		});
		conn.on("error", (e: Error) =>
			finish(
				sent
					? unknown(`failed (${e.message})`)
					: new Error(`the tool host is not available (${e.message}): nothing was run`),
			),
		);
		conn.on("close", () =>
			finish(
				sent ? unknown("closed the connection without answering") : new Error("the tool host is not available: nothing was run"),
			),
		);
	});
}
