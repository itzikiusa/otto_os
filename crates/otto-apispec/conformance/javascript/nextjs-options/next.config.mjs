/** @type {import('next').NextConfig} */
export default {
  // Only "clients.api.ts" and "about.page.tsx" are addresses; everything else in pages/ is not.
  pageExtensions: ['page.tsx', 'api.ts'],
  trailingSlash: true,
  i18n: { locales: ['en', 'de'], defaultLocale: 'en' },
  async rewrites() {
    return {
      beforeFiles: [
        { source: '/api/clients/newest', destination: '/api/clients/1' },
        { source: '/customers/:id', destination: '/api/clients/:id' },
        // With "locale: false" the language is part of the address.
        { source: '/de/mandanten/:id', destination: '/api/clients/:id', locale: false },
      ],
      afterFiles: [{ source: '/terms', destination: '/about' }],
      fallback: [
        { source: '/archive/:path*', destination: '/api/legacy/:path*' },
        { source: process.env.APP_HOOK_PATH, destination: '/api/health' },
      ],
    };
  },
};
