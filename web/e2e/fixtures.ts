// Every spec takes `test` from here: the pages of all of them are kept to this
// machine, where the server and its stand-ins are.
import { test as base } from '@playwright/test';

export { expect } from '@playwright/test';

/** The addresses outside this machine that a page asked for, and did not get. */
export const blocked: string[] = [];

export const test = base.extend<object, { keptHere: void }>({
  keptHere: [
    async ({ browser }, use) => {
      // Every context is made here: that of the `page` fixture, and those
      // behind `browser.newContext` and `browser.newPage`.
      const newContext = browser.newContext.bind(browser);
      browser.newContext = async (options) => {
        const context = await newContext(options);
        await context.route(
          (url) => url.hostname !== '127.0.0.1',
          (route) => {
            blocked.push(route.request().url());
            return route.abort('blockedbyclient');
          }
        );
        return context;
      };
      await use();
      browser.newContext = newContext;
    },
    { scope: 'worker', auto: true }
  ]
});
