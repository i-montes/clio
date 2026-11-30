// Loaded with `--import` by a test: undici's `sendHeaders` channel never reaches the bridge, as on
// a Node that stopped firing it.
import dc from 'node:diagnostics_channel';

const subscribe = dc.subscribe;
dc.subscribe = (name, fn) => (name === 'undici:client:sendHeaders' ? undefined : subscribe(name, fn));
