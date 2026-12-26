// Shared by the Vite plugin and `paraglide.compile.js`.
/** @type {import('@inlang/paraglide-js').CompilerOptions} */
export default {
  project: './project.inlang',
  outdir: './src/lib/paraglide',
  emitTsDeclarations: true,
  // A static app: there is no server side, neither in the build nor in tests.
  isServer: 'false',
  // The choice made with `setLocale`, else the browser's languages, else English.
  strategy: ['localStorage', 'preferredLanguage', 'baseLocale']
};
