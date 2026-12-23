export const API_ROOT = '/api/v1';

export const paths = {
  health: '/healthz',
  stations: { all: '/stations', one: '/stations/:stationId' },
} as const;
