import * as http from 'node:http';

import { createRequestListener } from 'remix/node-fetch-server';

import { createAppRouter } from './app/router.ts';

const router = createAppRouter();
http.createServer(createRequestListener((request) => router.fetch(request))).listen(Number(process.env.PORT ?? 44100));
