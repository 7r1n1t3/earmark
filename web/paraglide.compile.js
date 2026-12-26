// Generates the message functions without a Vite run, for the type check.
import { compile } from '@inlang/paraglide-js';
import config from './paraglide.config.js';

await compile(config);
