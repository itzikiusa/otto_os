import type { Reroute } from '@sveltejs/kit';

const translated: Record<string, string> = {
  '/coop/lebensmittel': '/coop/api/foods',
  '/coop/gesund': '/coop/healthz',
};

export const reroute: Reroute = ({ url }) => translated[url.pathname];
