// Node module hooks that stand in for GNOME Shell's gi:// and resource://
// imports, so the extension's code runs outside GNOME.
const mocks = {
  'gi://Gio': `export default { DBus: { session: { call: (...a) => globalThis.__calls.push(a) } }, DBusCallFlags: { NO_AUTO_START: 1 } };`,
  'gi://GLib': `export default { Variant: class { constructor(t, v) { this.t = t; this.v = v; } }, PRIORITY_DEFAULT: 0, SOURCE_CONTINUE: true, timeout_add: () => 7, source_remove: () => true };`,
  'gi://Meta': `export default { WindowType: { NORMAL: 0, DOCK: 1 } };`,
  'resource:///org/gnome/shell/extensions/extension.js': `export class Extension {}`,
  'resource:///org/gnome/shell/ui/main.js': `export const layoutManager = globalThis.__layout;`,
};
export async function resolve(spec, ctx, next) {
  if (spec in mocks) return { url: 'mock:' + spec, shortCircuit: true };
  return next(spec, ctx);
}
export async function load(url, ctx, next) {
  if (url.startsWith('mock:')) return { format: 'module', source: mocks[url.slice(5)], shortCircuit: true };
  return next(url, ctx);
}
