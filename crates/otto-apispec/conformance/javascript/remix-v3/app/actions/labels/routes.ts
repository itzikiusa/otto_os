import { get, route } from 'remix/routes';

export const labelRoutes = route({
  index: get('/'),
  show: get('/:labelId'),
});
