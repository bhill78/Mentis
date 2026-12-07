import assert from 'node:assert/strict'
import { connectionDestination, connectionValue } from '../src/quiet2/ops/OpsConnections'
import type { OpsConnection } from '../src/quiet2/ops/contract'
let checks = 0
const eq = (a: unknown, b: unknown) => { assert.deepEqual(a, b); checks++ }
const base: OpsConnection = { id: 'instance-fixture', name: 'Office Brain', base_url: 'https://example.invalid/mentis/', note: 'SSH forward' }
eq(connectionDestination(base), 'https://example.invalid/mentis/?operations=1')
eq(connectionDestination({ ...base, base_url: 'http://127.0.0.1:8780' }), 'http://127.0.0.1:8780/?operations=1')
eq(connectionValue({ ...base, name: ' Office Brain ', base_url: ' https://example.invalid/mentis/ ', note: ' SSH forward ' }), base)
eq(base.base_url, 'https://example.invalid/mentis/')
for (const base_url of ['javascript:alert(1)', 'data:text/html,hi', 'file:///C:/brain', '//example.invalid', '/relative', 'https://user:secret@example.invalid', 'https://example.invalid/?token=secret', 'https://example.invalid/#fragment', 'not a URL']) {
  assert.throws(() => connectionDestination({ ...base, base_url }), /HTTP or HTTPS/); checks++
}
for (const name of ['', ' ', '\n']) { assert.throws(() => connectionValue({ ...base, name }), /friendly name/); checks++ }
eq(connectionValue({ ...base, name: '<img src=x>', note: 'Literal <script> text' }).note, 'Literal <script> text')
eq(Object.keys(connectionValue(base)).sort(), ['base_url', 'id', 'name', 'note'])
console.log(`ops_connections_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
