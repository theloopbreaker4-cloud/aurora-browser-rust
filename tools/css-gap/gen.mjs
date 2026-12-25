import { pathToFileURL } from 'node:url';
import { writeFileSync } from 'node:fs';
const specs = await import(pathToFileURL(process.argv[2]).href);
const arr = v => v == null ? [] : (Array.isArray(v) ? v : [v]);
const out = [];
for (const spec of Object.values(specs)) {
  if (!spec || typeof spec !== 'object') continue;
  const base = { spec: spec.id || spec.title, title: spec.title, status: spec.status || '' };
  for (const [name, def] of Object.entries(spec.properties || {}))
    for (const t of arr(def.tests)) if (typeof t === 'string') out.push({ ...base, kind: 'property', name, props: [name], value: t });
  const vals = spec.values || {};
  for (const [name, def] of Object.entries(vals)) {
    if (name === 'properties' || !def || typeof def !== 'object') continue;
    const props = arr(def.properties).length ? arr(def.properties) : arr(vals.properties);
    if (!props.length) continue;
    for (const t of arr(def.tests)) if (typeof t === 'string') out.push({ ...base, kind: 'value', name, props, value: t });
  }
  for (const [name, def] of Object.entries(spec.selectors || {}))
    for (const t of arr(def.tests)) if (typeof t === 'string') out.push({ ...base, kind: 'selector', name, value: t });
  for (const [name, def] of Object.entries(spec.atrules || {})) {
    if (!/^@[\w-]+$/.test(name)) continue;
    const prelude = def.prelude ?? arr(def.preludes)[0] ?? '';
    out.push({ ...base, kind: 'atrule', name, value: `${name} ${prelude} {}`.replace(/\s+/g, ' ') });
  }
  for (const name of Object.keys(spec.globals || {})) out.push({ ...base, kind: 'global', name, value: name });
}
writeFileSync(process.argv[3], JSON.stringify(out));
console.log('tests', out.length, 'specs', new Set(out.map(o => o.spec)).size);
