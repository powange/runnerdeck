// Nuxt en mode SPA : Tauri sert les fichiers générés, il n'y a pas de serveur.
export default defineNuxtConfig({
  compatibilityDate: '2026-12-01',
  ssr: false,
  modules: ['@nuxt/ui'],
  css: ['~/assets/css/main.css'],
  devtools: { enabled: false },
  app: {
    head: { htmlAttrs: { lang: 'fr' }, title: 'RunnerDeck' },
  },
  // Aucune ressource distante dans la webview : icônes embarquées, pas de polices en ligne.
  icon: {
    provider: 'none',
    clientBundle: { scan: true },
  },
  ui: { fonts: false },
  devServer: { host: 'localhost', port: 3000 },
  vite: {
    clearScreen: false,
    envPrefix: ['VITE_', 'TAURI_'],
    server: { strictPort: true },
  },
  ignore: ['**/src-tauri/**', '**/target/**'],
})
