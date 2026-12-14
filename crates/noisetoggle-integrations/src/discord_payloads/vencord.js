/* NoiseToggleBridge BEGIN */
/* NoiseToggleBridge VERSION 4 */
(() => {
    if (global.__NoiseToggleBridgeVersion === 4) return;
    global.__NoiseToggleBridgeVersion = 4;

    const crypto = require("crypto");
    const electron = require("electron");
    const fs = require("fs");
    const http = require("http");
    const path = require("path");
    const settingsPath = path.join(process.env.APPDATA, "NoiseToggle", "settings.json");
    const readSettings = () => JSON.parse(fs.readFileSync(settingsPath, "utf8"));

    const getDiscordWindow = () => {
        const windows = electron.BrowserWindow.getAllWindows().filter(window => !window.isDestroyed());
        return windows.find(window => {
            try {
                return /^https:\/\/(canary\.|ptb\.)?discord\.com\//i.test(window.webContents.getURL());
            } catch {
                return false;
            }
        }) || windows[0];
    };

    const rendererSource = mode => `(async requested => {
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
}    )(${JSON.stringify(mode)})`;

    const evalInDiscord = async mode => {
        const window = getDiscordWindow();
        if (!window) throw new Error("Discord window was not found");
        return await window.webContents.executeJavaScript(rendererSource(mode), true);
    };

    // Screen-share audio redirect (Wave Link). Runs in Discord's renderer.
    // Discord captures a whole-screen share with "every process except
    // Discord" (soundshare id 1). While NoiseToggle keeps a fresh target pid
    // registered, that capture is pointed at NoiseToggle's stream audio router
    // instead, which carries every application's own audio exactly once.
    // Window shares and an expired or missing target keep Discord's behavior.
    const streamAudioRenderer = async target => {
        const STALE_MS = 5000;
        const state = globalThis.__NoiseToggleStreamAudio ??= {
            pid: null, expires: 0, redirected: false, installed: false, streamStore: null
        };
        state.pid = Number.isInteger(target) && target > 1 ? target : null;
        state.expires = state.pid ? Date.now() + STALE_MS : 0;

        // Hook the media engine's setGoLiveSource: every go-live (and every
        // quality update of a running one) passes the screen-share audio
        // target through it as desktopDescription.soundshareId.
        const webpack = globalThis.Vencord?.Webpack;
        if (!state.installed && webpack?.find) {
            const mediaEngineStore = webpack.find(candidate =>
                typeof candidate?.getMediaEngine === "function" &&
                typeof candidate?.getGoLiveSource === "function");
            let owner = null;
            try {
                owner = mediaEngineStore?.getMediaEngine?.() ?? null;
            } catch {}
            while (owner && !Object.prototype.hasOwnProperty.call(owner, "setGoLiveSource")) {
                owner = Object.getPrototypeOf(owner);
            }
            if (owner && typeof owner.setGoLiveSource === "function") {
                if (!owner.setGoLiveSource.__noiseToggle) {
                    const original = owner.setGoLiveSource;
                    const patched = function (settings, ...rest) {
                        const current = globalThis.__NoiseToggleStreamAudio;
                        const description = settings?.desktopDescription;
                        if (current && description) {
                            const redirect = description.soundshareId === 1 &&
                                current.pid != null && Date.now() < current.expires;
                            current.redirected = redirect;
                            if (redirect) {
                                settings = {
                                    ...settings,
                                    desktopDescription: {
                                        ...description,
                                        soundshareId: current.pid,
                                        useLoopback: true
                                    }
                                };
                            }
                        } else if (current && settings == null) {
                            current.redirected = false;
                        }
                        return original.call(this, settings, ...rest);
                    };
                    patched.__noiseToggle = true;
                    owner.setGoLiveSource = patched;
                }
                state.installed = true;
            }
        }
        if (!state.streamStore && webpack?.find) {
            state.streamStore = webpack.find(candidate =>
                typeof candidate?.getCurrentUserActiveStream === "function") ?? null;
        }

        let streaming = false;
        try {
            streaming = state.streamStore?.getCurrentUserActiveStream?.() != null;
        } catch {}
        if (!streaming) state.redirected = false;
        return { ok: true, installed: state.installed, active: state.redirected && streaming };
    };

    const streamAudioInDiscord = async pid => {
        const window = getDiscordWindow();
        if (!window) throw new Error("Discord window was not found");
        return await window.webContents.executeJavaScript(
            `(${streamAudioRenderer.toString()})(${JSON.stringify(pid)})`, true);
    };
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

    const start = () => {
        let settings;
        try {
            settings = readSettings();
        } catch (error) {
            console.error("[NoiseToggleBridge] Missing settings:", error);
            return;
        }

        const port = settings.BridgePort || settings.bridgePort || 28473;
        const token = settings.BridgeToken || settings.bridgeToken;
        const server = http.createServer((req, res) => {
            if (!loopback(req) || !sameToken(req.headers.authorization, `Bearer ${token}`)) {
                return send(res, 401, { error: "Unauthorized" });
            }
            if (req.method === "GET" && req.url === "/health") {
                return send(res, 200, { ok: true, bridgeVersion: 4 });
            }
            if (req.method === "GET" && req.url === "/state") {
                evalInDiscord(null)
                    .then(state => send(res, 200, state))
                    .catch(error => send(res, 500, { error: String(error?.message || error) }));
                return;
            }
            if (req.method === "POST" && ["/suppression", "/krisp"].includes(req.url)) {
                let body = "";
                req.on("data", chunk => {
                    body += chunk;
                    if (body.length > 64 * 1024) req.destroy();
                });
                req.on("end", () => {
                    try {
                        const request = JSON.parse(body || "{}");
                        const mode = req.url === "/krisp" && typeof request.enabled === "boolean"
                            ? (request.enabled ? "krisp" : "none")
                            : request.mode;
                        if (!["none", "standard", "krisp"].includes(mode)) {
                            return send(res, 400, { error: "Invalid noise suppression mode" });
                        }
                        evalInDiscord(mode)
                            .then(state => send(res, 200, state))
                            .catch(error => send(res, 500, { error: String(error?.message || error) }));
                    } catch (error) {
                        send(res, 400, { error: String(error?.message || error) });
                    }
                });
                return;
            }
            if (req.method === "POST" && req.url === "/stream-audio") {
                let body = "";
                req.on("data", chunk => {
                    body += chunk;
                    if (body.length > 64 * 1024) req.destroy();
                });
                req.on("end", () => {
                    try {
                        const request = JSON.parse(body || "{}");
                        const pid = request.pid ?? null;
                        if (pid !== null && !(Number.isInteger(pid) && pid > 1)) {
                            return send(res, 400, { error: "Invalid stream audio pid" });
                        }
                        streamAudioInDiscord(pid)
                            .then(state => send(res, 200, state))
                            .catch(error => send(res, 500, { error: String(error?.message || error) }));
                    } catch (error) {
                        send(res, 400, { error: String(error?.message || error) });
                    }
                });
                return;
            }
            send(res, 404, { error: "Not found" });
        });

        server.on("error", error => console.error("[NoiseToggleBridge] Server error:", error));
        server.listen(port, "127.0.0.1", () =>
            console.log(`[NoiseToggleBridge] v4 listening on 127.0.0.1:${port}`));
    };

    try {
        electron.app?.whenReady ? electron.app.whenReady().then(start) : start();
    } catch (error) {
        console.error("[NoiseToggleBridge] Startup failed:", error);
    }
})();
/* NoiseToggleBridge END */