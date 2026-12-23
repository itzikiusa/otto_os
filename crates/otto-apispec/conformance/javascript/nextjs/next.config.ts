import type { NextConfig } from 'next';

const nextConfig: NextConfig = {
  basePath: '/studio',
  async rewrites() {
    return [
      { source: '/v0/shoots/:id', destination: '/api/shoots/:id' },
      { source: process.env.FEED_PATH ?? '/feed.xml', destination: '/api/health' },
      { source: process.env.APP_HOOK_PATH!, destination: '/api/hook' },
    ];
  },
  async redirects() {
    return [{ source: '/old', destination: '/', permanent: true }];
  },
};

export default nextConfig;
