import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  classifyProdTarget,
  isMutatingApiCall,
  isProdApiEnv,
  isProdApiUrl,
  resolveTemplateUrl,
  scriptMayAlterRequest,
} from '../src/modules/api/prodGuard.ts';

test('isProdApiEnv detects production environment names without false positives', () => {
  assert.equal(isProdApiEnv('Production'), true);
  assert.equal(isProdApiEnv('prod'), true);
  assert.equal(isProdApiEnv('PRD'), true);
  assert.equal(isProdApiEnv('Live'), true);
  assert.equal(isProdApiEnv('API Prod'), true);
  assert.equal(isProdApiEnv('payments-prod-eu'), true);
  assert.equal(isProdApiEnv('us_production'), true);

  assert.equal(isProdApiEnv(''), false);
  assert.equal(isProdApiEnv(null), false);
  assert.equal(isProdApiEnv(undefined), false);
  assert.equal(isProdApiEnv('Staging'), false);
  assert.equal(isProdApiEnv('Preprod'), false);
  assert.equal(isProdApiEnv('pre-prod'), false);
  assert.equal(isProdApiEnv('non-prod'), false);
  assert.equal(isProdApiEnv('Development'), false);
  assert.equal(isProdApiEnv('Local'), false);
  assert.equal(isProdApiEnv('Products'), false);
});

test('isMutatingApiCall flags mutating HTTP/SSE verbs and all gRPC calls', () => {
  assert.equal(isMutatingApiCall({ kind: 'http', method: 'GET' }), false);
  assert.equal(isMutatingApiCall({ kind: 'http', method: 'head' }), false);
  assert.equal(isMutatingApiCall({ kind: 'http', method: 'OPTIONS' }), false);
  assert.equal(isMutatingApiCall({ kind: 'http', method: 'POST' }), true);
  assert.equal(isMutatingApiCall({ kind: 'http', method: 'PUT' }), true);
  assert.equal(isMutatingApiCall({ kind: 'http', method: 'PATCH' }), true);
  assert.equal(isMutatingApiCall({ kind: 'http', method: 'DELETE' }), true);
  assert.equal(isMutatingApiCall({ kind: 'grpc', method: 'POST' }), true);
  assert.equal(isMutatingApiCall({ kind: 'grpc', method: 'GET' }), true);
  assert.equal(isMutatingApiCall({ kind: 'sse', method: 'GET' }), false);
  assert.equal(isMutatingApiCall({ kind: 'sse', method: 'POST' }), true);
  assert.equal(isMutatingApiCall({ kind: 'websocket', method: 'GET' }), false);
});

test('isProdApiUrl detects production hosts while excluding local and non-prod hosts', () => {
  assert.equal(isProdApiUrl('https://api.prod.example.com/v1/orders'), true);
  assert.equal(isProdApiUrl('wss://live.payments.company.io/stream'), true);
  assert.equal(isProdApiUrl('https://billing-prd.internal/charge'), true);
  assert.equal(isProdApiUrl('https://staging.example.com/v1/orders'), false);
  assert.equal(isProdApiUrl('https://preprod.example.com/v1/orders'), false);
  assert.equal(isProdApiUrl('http://localhost:8080/prod'), false);
  assert.equal(isProdApiUrl('http://127.0.0.1:9000/api'), false);
  assert.equal(isProdApiUrl('https://prod-staging.example.com/v1'), false);
});

test('classifyProdTarget resolves template URLs and flags pre-request scripts that can mutate requests', () => {
  const directProd = classifyProdTarget({
    envName: null,
    url: 'https://{{host}}/orders',
    vars: { host: 'api.prod.acme.io' },
    kind: 'http',
    method: 'DELETE',
  });
  assert.equal(directProd.isProd, true);
  assert.equal(directProd.mayMutate, true);
  assert.equal(directProd.resolvedUrl, 'https://api.prod.acme.io/orders');

  const scriptedGet = classifyProdTarget({
    envName: 'Production',
    url: 'https://api.acme.io/items',
    kind: 'http',
    method: 'GET',
    preRequestScript: 'pm.request.method = "DELETE";',
  });
  assert.equal(scriptedGet.isProd, true);
  assert.equal(scriptedGet.scriptCanAlterRequest, true);
  assert.equal(scriptedGet.mayMutate, true);
  assert.equal(scriptMayAlterRequest('console.log("hi")'), false);
  assert.equal(resolveTemplateUrl('{{base}}/x', { base: 'https://a.test' }), 'https://a.test/x');
});
