// Runs the GNOME extension against a fake Shell and prints Update bodies.
// Usage: node gnome-harness.mjs <extension.js>
import { register } from 'node:module';
import { pathToFileURL } from 'node:url';
register('./gnome-loader.mjs', import.meta.url);

globalThis.__calls = [];
const handlers = [];
const win = (pid, cls, mon, type = 0) => ({
  get_pid: () => pid, get_wm_class: () => cls, get_gtk_application_id: () => null,
  get_sandboxed_app_id: () => null, get_monitor: () => mon, get_window_type: () => type,
  is_skip_taskbar: () => false,
});
const game = win(4242, 'cs2', 1);
const display = {
  focus_window: game,
  list_all_windows: () => [game, win(9, 'gnome-shell', 0, 1)],
  connect: (sig, f) => { handlers.push([sig, f]); return handlers.length; },
  disconnect: () => {},
};
globalThis.global = { display };
globalThis.__layout = {
  monitors: [{ index: 0, x: 0, y: 0, width: 1600, height: 1000 }, { index: 1, x: 1600, y: 0, width: 1920, height: 1080 }],
  primaryIndex: 0,
  connect: () => 1, disconnect: () => {},
};
const mod = await import(pathToFileURL(process.argv[2]).href);
const ext = new mod.default();
ext.enable();
// Unchanged: no second call.
handlers.find(([s]) => s === 'notify::focus-window')[1]();
ext.disable();
for (const c of globalThis.__calls)
  console.log(JSON.stringify({ service: c[0], path: c[1], iface: c[2], method: c[3], body: c[4].v[0], sig: c[4].t }));
