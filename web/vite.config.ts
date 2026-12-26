import { paraglideVitePlugin } from '@inlang/paraglide-js';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vitest/config';
import paraglide from './paraglide.config.js';

export default defineConfig({
  plugins: [paraglideVitePlugin(paraglide), sveltekit()],
  // `e2e/` is Playwright's.
  test: { include: ['src/**/*.test.ts'] }
});
