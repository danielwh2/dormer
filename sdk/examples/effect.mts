import * as Effect from 'effect/Effect';
import { Session } from '../lib/index.mjs';

const read = Effect.acquireUseRelease(
  Effect.sync(() => new Session()),
  session => Effect.tryPromise(async () => {
    await session.call('preview_open', {url: 'about:blank'});
    return (await session.call('preview_evaluate', {expression: '6 * 7'})).value;
  }),
  session => Effect.promise(() => session.close()),
);
console.log(await Effect.runPromise(read));
