import assert from "node:assert/strict";
import { test } from "node:test";
import { keychainName, oneAtATime, sealToken, serveItemName, servedToken, tokenFor, type KeyStore } from "../src/bun/token.ts";

const prod = "https://prod.example.com";
const staging = "https://staging.example.com";

test("a token comes back for the address it was saved for, and only that", () => {
	const item = sealToken(prod, "s3cret");
	assert.equal(tokenFor(item, prod), "s3cret");
	assert.equal(tokenFor(item, staging), "", "another host");
	assert.equal(tokenFor(item, "http://prod.example.com"), "", "another scheme");
	assert.equal(tokenFor(item, "https://prod.example.com:8443"), "", "another port");
	assert.equal(tokenFor(item, ""), "");
});

test("whatever is not what this app writes is no token for any address", () => {
	for (const item of [null, undefined, "", "a bare token", "{}", "[]", "null", '{"origin":"x"}', '{"token":"t"}', '{"origin":"https://prod.example.com","token":5}', "{not json"]) {
		assert.equal(tokenFor(item as string | null | undefined, prod), "", String(item));
	}
});

test("a token with any characters survives the round trip", () => {
	const token = 'to"ken\n</script>\\ `${x}';
	assert.equal(tokenFor(sealToken(prod, token), prod), token);
});

test("an item names its connection", () => {
	assert.equal(keychainName("abc"), "connection:abc");
	assert.equal(serveItemName("abc"), "serve:abc");
});

/** The Keychain as a map, which a test can look into. */
function keychain() {
	const items = new Map<string, string>();
	const keys: KeyStore = {
		get: async (n) => items.get(n) ?? null,
		set: async (n, v) => void items.set(n, v),
		delete: async (n) => void items.delete(n),
	};
	return { items, keys };
}

test("a served database's token is made once, kept before it is used, and the same at every start", async () => {
	const { items, keys } = keychain();
	let made = 0;
	const make = () => `token-${++made}`;
	const first = await servedToken(keys, "db1", "/Users/me/shop.fennec", make);
	assert.equal(first, "token-1");
	assert.equal(items.get("serve:db1"), sealToken("file:/Users/me/shop.fennec", "token-1"), "kept for its file, before any server has it");
	assert.equal(await servedToken(keys, "db1", "/Users/me/shop.fennec", make), "token-1", "the apps that hold it keep working");
	assert.equal(made, 1);
});

test("New token replaces it; a file moved is another file, and gets a token of its own", async () => {
	const { keys } = keychain();
	let made = 0;
	const make = () => `token-${++made}`;
	await servedToken(keys, "db1", "/a/shop.fennec", make);
	assert.equal(await servedToken(keys, "db1", "/a/shop.fennec", make, true), "token-2");
	assert.equal(await servedToken(keys, "db1", "/a/shop.fennec", make), "token-2");
	assert.equal(await servedToken(keys, "db1", "/b/shop.fennec", make), "token-3", "an item for another path is none");
});

test("a Keychain that refuses the token: no token comes back, so no server is started with one it does not hold", async () => {
	const keys: KeyStore = { get: async () => null, set: async () => Promise.reject(new Error("denied")), delete: async () => {} };
	await assert.rejects(servedToken(keys, "db1", "/a/shop.fennec", () => "t"), /denied/);
});

/**
 * A store as Windows' Credential Manager behaves: a delete or a write that
 * another call overlaps is answered and not kept. Each call is held open until
 * the test lets it go (`finish`), so what overlaps is the test's to say.
 */
function credentialManager(items: Map<string, string>) {
	const open: { what: string; done: () => void }[] = [];
	const call = (what: string, apply: () => void) =>
		new Promise<void>((resolve) => {
			const overlapped = open.length > 0;
			open.push({
				what,
				done: () => {
					// Lost when another call was open when it started, or opened since.
					if (!overlapped && open.length === 1) apply();
					resolve();
				},
			});
		});
	const keys: KeyStore = {
		get: async (n) => (await call(`get ${n}`, () => {}), items.get(n) ?? null),
		set: (n, v) => call(`set ${n}`, () => void items.set(n, v)),
		delete: (n) => call(`delete ${n}`, () => void items.delete(n)),
	};
	/** Settles the first open call, once the calls asked for so far have started. */
	const finish = async () => {
		await new Promise(setImmediate);
		const first = open[0]!;
		first.done();
		open.shift();
		await new Promise(setImmediate);
		return first.what;
	};
	return { keys, open: () => open.map((c) => c.what), finish };
}

test("calls side by side lose a delete on Windows; one at a time, in the order asked, they lose nothing", async () => {
	// The launcher's reads of the other connections beside a removal's delete (remote.mjs's "every item is gone").
	const side = new Map([["connection:a", "x"], ["connection:b", "y"]]);
	const raw = credentialManager(side);
	const both = Promise.all([raw.keys.get("connection:a"), raw.keys.delete("connection:b")]);
	await new Promise(setImmediate);
	assert.deepEqual(raw.open(), ["get connection:a", "delete connection:b"], "both under way at once");
	await raw.finish();
	await raw.finish();
	await both;
	assert.ok(side.has("connection:b"), "the delete was answered and not kept");

	const items = new Map([["connection:a", "x"], ["connection:b", "y"]]);
	const cm = credentialManager(items);
	const keys = oneAtATime(cm.keys);
	const asked = Promise.all([keys.get("connection:a"), keys.delete("connection:b"), keys.set("connection:c", "z"), keys.get("connection:b")]);
	await new Promise(setImmediate);
	assert.deepEqual(cm.open(), ["get connection:a"], "the first alone");
	assert.equal(await cm.finish(), "get connection:a");
	assert.deepEqual(cm.open(), ["delete connection:b"], "the next once it settled");
	assert.equal(await cm.finish(), "delete connection:b");
	assert.equal(await cm.finish(), "set connection:c");
	assert.equal(await cm.finish(), "get connection:b");
	assert.deepEqual(await asked, ["x", undefined, undefined, null]);
	assert.deepEqual([...items], [["connection:a", "x"], ["connection:c", "z"]]);
});

test("a call that fails is its caller's alone: the next still runs", async () => {
	const ran: string[] = [];
	const keys = oneAtATime({
		get: async (n) => (ran.push(`get ${n}`), "t"),
		set: () => {
			ran.push("set");
			// Thrown, not returned: win32.ts's write throws where CredWriteW fails.
			throw new Error("CredWriteW failed");
		},
		delete: async () => {
			ran.push("delete");
			throw new Error("denied");
		},
	});
	const set = keys.set("connection:a", "v");
	const del = keys.delete("connection:a");
	const get = keys.get("connection:a");
	await assert.rejects(set, /CredWriteW failed/);
	await assert.rejects(del, /denied/);
	assert.equal(await get, "t");
	assert.deepEqual(ran, ["set", "delete", "get connection:a"]);
});
