import { createRouter, defineEventHandler, useBase } from 'h3';

const router = createRouter();

router.get('/test', defineEventHandler(() => ({ playing: false })));
router.post('/:station/play', defineEventHandler((event) => ({ station: getRouterParam(event, 'station') })));

export default useBase('/api/radio', router.handler);
