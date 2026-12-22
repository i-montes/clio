// Web Push for Clio's page: what `cli/web/push.rs` runs with Node, its orders on standard input
// (never in the arguments: they hold the page's signing key) and its answer on standard output.
//
//   {"op":"keys"}                                          -> {"public","private"}
//   {"op":"send","public","private","devices","payload"}   -> {"results":[{"endpoint","status"}]}
//
// The payload goes encrypted for the device alone (RFC 8291, aes128gcm): the browser's push
// service carries it and cannot read it. The page signs who sends it (VAPID, RFC 8292). Only
// Node's own crypto and fetch.
import { createECDH, createCipheriv, createPrivateKey, hkdfSync, randomBytes, sign } from "node:crypto";

const b64 = (b) => Buffer.from(b).toString("base64url");
const bytes = (s) => Buffer.from(s, "base64url");
const hkdf = (key, salt, info, n) => Buffer.from(hkdfSync("sha256", key, salt, info, n));

function keys() {
	const e = createECDH("prime256v1");
	const pub = e.generateKeys();
	// Node gives the private number without its leading zeros.
	const priv = Buffer.concat([Buffer.alloc(32), e.getPrivateKey()]).subarray(-32);
	return { public: b64(pub), private: b64(priv) };
}

function encrypt({ p256dh, auth }, text) {
	const e = createECDH("prime256v1");
	const [mine, theirs] = [e.generateKeys(), bytes(p256dh)];
	const info = Buffer.concat([Buffer.from("WebPush: info\0"), theirs, mine]);
	const ikm = hkdf(e.computeSecret(theirs), bytes(auth), info, 32);
	const salt = randomBytes(16);
	const c = createCipheriv(
		"aes-128-gcm",
		hkdf(ikm, salt, "Content-Encoding: aes128gcm\0", 16),
		hkdf(ikm, salt, "Content-Encoding: nonce\0", 12),
	);
	const size = Buffer.alloc(4);
	size.writeUInt32BE(4096);
	// One record, the last: its text and the byte 2.
	const body = [c.update(text), c.update(Buffer.from([2])), c.final(), c.getAuthTag()];
	return Buffer.concat([salt, size, Buffer.from([mine.length]), mine, ...body]);
}

function vapid(o, endpoint) {
	const pub = bytes(o.public);
	const jwk = { kty: "EC", crv: "P-256", x: b64(pub.subarray(1, 33)), y: b64(pub.subarray(33)), d: o.private };
	// `sub` is where a push service would write to whoever sends: nothing of the person's.
	const claims = {
		aud: new URL(endpoint).origin,
		exp: Math.floor(Date.now() / 1000) + 12 * 3600,
		sub: "mailto:clio@example.com",
	};
	const head = [{ typ: "JWT", alg: "ES256" }, claims].map((x) => b64(JSON.stringify(x))).join(".");
	const key = { key: createPrivateKey({ key: jwk, format: "jwk" }), dsaEncoding: "ieee-p1363" };
	return `vapid t=${head}.${b64(sign("sha256", Buffer.from(head), key))}, k=${o.public}`;
}

async function send(o, d) {
	try {
		const r = await fetch(d.endpoint, {
			method: "POST",
			redirect: "error",
			signal: AbortSignal.timeout(10_000),
			headers: {
				Authorization: vapid(o, d.endpoint),
				"Content-Encoding": "aes128gcm",
				"Content-Type": "application/octet-stream",
				TTL: "86400",
				Urgency: "high",
			},
			body: encrypt(d, JSON.stringify(o.payload)),
		});
		return { endpoint: d.endpoint, status: r.status };
	} catch {
		return { endpoint: d.endpoint, status: 0 };
	}
}

let input = "";
for await (const c of process.stdin) input += c;
const o = JSON.parse(input);
const out = o.op === "keys" ? keys() : { results: await Promise.all(o.devices.map((d) => send(o, d))) };
process.stdout.write(JSON.stringify(out));
