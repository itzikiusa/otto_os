import { del, form, get, head, options, patch, post, put, resource, resources, route } from 'remix/routes';

import { labelRoutes } from './actions/labels/routes.ts';

export const routes = route({
  home: get('/'),
  health: '/healthz',
  api: route('/api/v1', {
    albums: {
      ...resources('albums', { exclude: ['new', 'edit'] }),
      rename: patch('/albums/:id'),
      cover: put('/albums/:id/cover'),
      songs: resources('albums/:albumId/songs', { only: ['index', 'show'], param: 'songId', names: { show: 'view' } }),
    },
    profile: resource('profile', { only: ['show', 'edit', 'update'] }),
  }),
  labels: route('/labels', labelRoutes),
  contact: form('/contact'),
  search: { method: 'GET', pattern: '/search' },
  docs: get('/docs(/v:version)/:category/*slug'),
  files: get('/files/*path'),
  picture: get('/pictures/:name.:format'),
  probe: { head: head('/probe'), options: options('/probe') },
  staff: {
    session: get('/staff/session'),
    dropCache: del('/staff/cache/:region'),
  },
  partner: get('://partners.example/rates'),
});
