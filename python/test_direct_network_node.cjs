"use strict";

const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { test } = require("node:test");

const preload = require.resolve("./backend/direct_network.cjs");
const ipv4 = "192.0.2.35";
const ipv6 = "2001:db8::35";

function runNode(script, options = {}) {
    const result = spawnSync(process.execPath, ["-e", script], {
        encoding: "utf8",
        env: { ...options },
    });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
}

test("preload is scoped to the Node process with the direct-mode flag", () => {
    const script = `
        const assert = require("node:assert/strict");
        const socket = require("node:net").Socket.prototype;
        const original = socket.connect;
        require(${JSON.stringify(preload)});
        assert.equal(socket.connect, original);
    `;
    runNode(script);
    runNode(script, { GOYMUSIC_NODE_IPV4: ipv4, GOYMUSIC_NODE_IPV6: ipv6 });
});

test("normalized connect arguments preserve callbacks, loopback and IPC", () => {
    runNode(`
        const assert = require("node:assert/strict");
        const socket = require("node:net").Socket.prototype;
        Object.defineProperty(process, "platform", { value: "win32" });
        const calls = [];
        socket.connect = function (...args) { calls.push([this, args]); return this; };
        require(${JSON.stringify(preload)});
        const receiver = {};
        const callback = () => {};
        const lookup = () => {};

        const remote = { port: 443, host: "example.test", family: "IPv6", lookup };
        assert.equal(socket.connect.call(receiver, [remote, callback]), receiver);
        assert.deepEqual(calls.shift(), [receiver, [{ ...remote, family: 6, localAddress: ${JSON.stringify(ipv6)} }, callback]]);
        assert.equal(remote.family, "IPv6");

        const literal = { port: 443, host: "192.0.2.1" };
        socket.connect.call(receiver, literal, callback);
        assert.deepEqual(calls.shift(), [receiver, [{ ...literal, family: 4, localAddress: ${JSON.stringify(ipv4)} }, callback]]);

        for (const options of [
            { host: "127.0.0.2", port: 10 },
            { host: "localhost", port: 10 },
            { host: "::1", port: 10 },
            { host: "::ffff:7f00:1", port: 10 },
            { host: "LOCALHOST.", port: 10 },
            { host: "::ffff:127.0.0.1", port: 10 },
            { path: "test-pipe" },
        ]) {
            const normalized = [options, callback];
            socket.connect.call(receiver, normalized);
            assert.equal(calls.shift()[1][0], normalized);
        }
    `, { GOYMUSIC_DIRECT_IFINDEX: "513", GOYMUSIC_NODE_IPV4: ipv4, GOYMUSIC_NODE_IPV6: ipv6 });
});

test("missing IPv6 address fails before the mocked socket can connect", () => {
    runNode(`
        const assert = require("node:assert/strict");
        const socket = require("node:net").Socket.prototype;
        Object.defineProperty(process, "platform", { value: "win32" });
        socket.connect = () => assert.fail("unexpected connection");
        require(${JSON.stringify(preload)});
        assert.throws(() => socket.connect({ host: "2001:db8::1", port: 443 }), { code: "EADDRNOTAVAIL" });
    `, { GOYMUSIC_DIRECT_IFINDEX: "513", GOYMUSIC_NODE_IPV4: ipv4 });
});
