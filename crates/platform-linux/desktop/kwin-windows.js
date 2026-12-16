// SPDX-License-Identifier: AGPL-3.0-only
// Open Surround window tracking for KDE Plasma 6 (KWin script).
// Tells Open Surround which screen each app's windows are on, so an app
// on a side screen can sound from that side. Sends only window positions,
// app ids and screen geometry, over the session bus.
const SERVICE = "org.bennas.opensurround.Windows";
const PATH = "/org/bennas/opensurround/Windows";
const IFACE = "org.bennas.opensurround.Windows";

function snapshot() {
    const outputs = workspace.screens.map(function (o) {
        const g = o.geometry;
        return { name: o.name, x: g.x, y: g.y, width: g.width, height: g.height };
    });
    const windows = workspace.windowList()
        .filter(function (w) { return w.normalWindow && !w.skipTaskbar; })
        .map(function (w) {
            return {
                pid: w.pid,
                app: String(w.desktopFileName || ""),
                class: String(w.resourceClass || ""),
                output: w.output ? w.output.name : "",
                active: !!w.active,
            };
        });
    return JSON.stringify({ outputs: outputs, windows: windows });
}

let last = "";
function send(force) {
    const s = snapshot();
    if (!force && s === last) {
        return;
    }
    last = s;
    callDBus(SERVICE, PATH, IFACE, "Update", s);
}

function watch(w) {
    w.outputChanged.connect(function () { send(false); });
}

workspace.windowList().forEach(watch);
workspace.windowAdded.connect(function (w) { watch(w); send(false); });
workspace.windowRemoved.connect(function () { send(false); });
workspace.windowActivated.connect(function () { send(false); });
workspace.screensChanged.connect(function () { send(false); });
send(true);
