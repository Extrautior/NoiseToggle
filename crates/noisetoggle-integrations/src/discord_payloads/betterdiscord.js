/**
 * @name NoiseToggleBridge
 * @description Authenticated localhost bridge for NoiseToggle Discord Krisp control.
 * @version 3.0.0
 * @author Extrautior
 */
module.exports = class NoiseToggleBridge {
    start() {
        const crypto = require("crypto");
        const fs = require("fs");
        const http = require("http");
        const path = require("path");
        const settingsPath = path.join(process.env.APPDATA, "NoiseToggle", "settings.json");
        const readSettings = () => JSON.parse(fs.readFileSync(settingsPath, "utf8"));

        const controlSuppression = (async requested => {
    const unwrap = module => [module, module?.default, module?.Z, module?.ZP]
        .filter((value, index, values) => value && values.indexOf(value) === index);

    const findModule = predicate => {
        const matchingExport = module => unwrap(module).find(candidate =>
            candidate[Symbol.toStringTag] !== "IntlMessagesProxy" && predicate(candidate));
        const vencord = globalThis.Vencord?.Webpack;
        const betterDiscord = globalThis.BdApi?.Webpack;
        for (const find of [
            vencord?.find?.bind(vencord),
            betterDiscord?.getModule?.bind(betterDiscord)
        ]) {
            try {
                const found = matchingExport(find?.(module => !!matchingExport(module)));
                if (found) return found;
            } catch {}
        }
        return null;
    };

    const wait = () => new Promise(resolve => setTimeout(resolve, 100));
    let store;
    let actions;
    for (let attempt = 0; attempt < 10; attempt++) {
        store = findModule(candidate =>
            typeof candidate.getNoiseCancellation === "function" &&
            typeof candidate.getNoiseSuppression === "function" &&
            (typeof candidate.getMediaEngine === "function" || typeof candidate.getInputDeviceId === "function"));
        actions = requested === null ? null : findModule(candidate =>
            typeof candidate.setNoiseCancellation === "function" &&
            typeof candidate.setNoiseSuppression === "function");
        if (store && (requested === null || actions)) break;
        await wait();
    }
    if (!store) throw new Error("Discord's noise suppression state is unavailable");

    const readMode = () => {
        const krisp = store.getNoiseCancellation();
        const standard = store.getNoiseSuppression();
        if (typeof krisp !== "boolean" || typeof standard !== "boolean") {
            throw new Error("Discord returned an unsupported noise suppression state");
        }
        return krisp ? "krisp" : standard ? "standard" : "none";
    };

    const report = mode => ({ ok: true, mode, krispEnabled: mode === "krisp", KrispEnabled: mode === "krisp" });
    const current = readMode();
    if (requested === null || current === requested) return report(current);
    if (!actions) throw new Error("Discord's noise suppression controls are unavailable");

    if (requested === "krisp") {
        await Promise.resolve(actions.setNoiseSuppression(false));
        await Promise.resolve(actions.setNoiseCancellation(true));
    } else {
        await Promise.resolve(actions.setNoiseCancellation(false));
        await Promise.resolve(actions.setNoiseSuppression(requested === "standard"));
    }

    for (let attempt = 0; attempt < 10; attempt++) {
        if (readMode() === requested) return report(requested);
        await wait();
    }
    throw new Error("Discord's live noise suppression mode did not match " + requested);
}        );

        const send = (res, status, payload) => {
            const body = JSON.stringify(payload);
            res.writeHead(status, {
                "Content-Type": "application/json",
                "Content-Length": Buffer.byteLength(body),
                "Cache-Control": "no-store"
            });
            res.end(body);
        };
        const loopback = req => ["127.0.0.1", "::1", "::ffff:127.0.0.1"].includes(req.socket?.remoteAddress);
        const sameToken = (actual, expected) => {
            const left = Buffer.from(actual || "");
            const right = Buffer.from(expected || "");
            return left.length === right.length && left.length > 0 && crypto.timingSafeEqual(left, right);
        };

        const settings = readSettings();
        const token = settings.BridgeToken || settings.bridgeToken;
        const port = settings.BridgePort || settings.bridgePort || 28473;
        this.server = http.createServer(async (req, res) => {
            if (!loopback(req) || !sameToken(req.headers.authorization, `Bearer ${token}`)) {
                return send(res, 401, { error: "Unauthorized" });
            }
            if (req.method === "GET" && req.url === "/health") return send(res, 200, { ok: true, bridgeVersion: 3 });

            if (req.method === "GET" && req.url === "/state") {
                try {
                    return send(res, 200, await controlSuppression(null));
                } catch (error) {
                    return send(res, 500, { error: String(error?.message || error) });
                }
            }
            if (req.method === "POST" && ["/suppression", "/krisp"].includes(req.url)) {
                let body = "";
                req.on("data", chunk => {
                    body += chunk;
                    if (body.length > 64 * 1024) req.destroy();
                });
                req.on("end", async () => {
                    try {
                        const request = JSON.parse(body || "{}");
                        const mode = req.url === "/krisp" && typeof request.enabled === "boolean"
                            ? (request.enabled ? "krisp" : "none")
                            : request.mode;
                        if (!["none", "standard", "krisp"].includes(mode)) return send(res, 400, { error: "Invalid noise suppression mode" });
                        send(res, 200, await controlSuppression(mode));
                    } catch (error) {
                        send(res, 500, { error: String(error?.message || error) });
                    }
                });
                return;
            }
            send(res, 404, { error: "Not found" });
        });
        this.server.listen(port, "127.0.0.1");
    }

    stop() {
        this.server?.close();
        this.server = null;
    }
};