// Runs the KWin script against a fake KWin and prints every Update body.
// Usage: node kwin-harness.js <kwin-windows.js>
const fs = require("fs");
const vm = require("vm");

function signal() {
    const fns = [];
    return { connect: f => fns.push(f), emit: (...a) => fns.forEach(f => f(...a)) };
}
function output(name, x, y, width, height) {
    return { name, geometry: { x, y, width, height } };
}
const left = output("DP-1", 0, 0, 2560, 1440);
const right = output("HDMI-A-1", 2560, 0, 1920, 1080);
function window(pid, cls, out, active) {
    return { pid, resourceClass: cls, desktopFileName: "", output: out, active,
             normalWindow: true, skipTaskbar: false, outputChanged: signal() };
}
const game = window(4242, "cs2", left, true);
const panel = Object.assign(window(1, "plasmashell", left, false), { normalWindow: false });
const wins = [game, panel];
const workspace = {
    screens: [left, right],
    windowList: () => wins,
    windowAdded: signal(), windowRemoved: signal(),
    windowActivated: signal(), screensChanged: signal(),
};
const ctx = {
    workspace, JSON, String,
    callDBus: (service, path, iface, method, body) =>
        console.log(JSON.stringify({ service, path, iface, method, body })),
};
vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), ctx);
// Move the game to the right screen; KWin emits outputChanged.
game.output = right;
game.outputChanged.emit();
// Same state again: nothing sent.
workspace.windowActivated.emit(game);
