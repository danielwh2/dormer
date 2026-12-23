import { pathToFileURL } from 'node:url';
import { call } from '../build/index.mjs';

export { call };

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  console.log(JSON.stringify(call(process.argv[2] ?? 'list', JSON.parse(process.argv[3] ?? '{}'))));
}
