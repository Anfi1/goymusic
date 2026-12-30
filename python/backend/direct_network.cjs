"use strict";

const net = require("node:net");

const loopback = new net.BlockList();
loopback.addSubnet("127.0.0.0", 8);
loopback.addAddress("::1", "ipv6");

function bindOptions(options, ipv4, ipv6) {
    const host = options.host;
    const literal = net.isIP(host);
    if (options.path || !host || /^localhost\.?$/i.test(host)
        || (literal && loopback.check(host, literal === 6 ? "ipv6" : "ipv4"))) {
        return options;
    }
    const family = literal || (options.family === "IPv6" ? 6 : options.family === "IPv4" ? 4 : options.family)
        || (ipv4 ? 4 : 6);
    const localAddress = family === 4 ? ipv4 : ipv6;
    if (!localAddress) {
        throw Object.assign(new Error("No suitable address on the selected interface"), { code: "EADDRNOTAVAIL" });
    }
    return { ...options, family, localAddress };
}

if (process.platform === "win32" && process.env.GOYMUSIC_DIRECT_IFINDEX) {
    // Только дочерние процессы плеера. И fetch, и HTTPS открывают TCP через Socket.connect.
    const { GOYMUSIC_NODE_IPV4: ipv4, GOYMUSIC_NODE_IPV6: ipv6 } = process.env;
    const connect = net.Socket.prototype.connect;
    net.Socket.prototype.connect = function (...args) {
        // net.connect передает уже нормализованную пару [options, callback].
        const params = Array.isArray(args[0]) ? args[0] : args;
        const first = params[0];
        let options;
        if (typeof first === "object" && first !== null) {
            options = first;
        } else if ((typeof first === "number" || (typeof first === "string" && /^\d+$/.test(first))) && typeof params[1] === "string") {
            options = { port: first, host: params[1] };
        } else {
            return connect.apply(this, args);
        }
        const bound = bindOptions(options, ipv4, ipv6);
        if (bound === options) return connect.apply(this, args);
        const callback = params.at(-1);
        return typeof callback === "function" ? connect.call(this, bound, callback) : connect.call(this, bound);
    };
}

module.exports = { bindOptions };
