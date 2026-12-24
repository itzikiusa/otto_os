import { test, expect, type Page } from '@playwright/test';
import { createServer, type Server } from 'node:net';
import type { AddressInfo } from 'node:net';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow, openApiEditor, openPage } from './helpers';

// Messages in the API client, against a small STOMP broker in this process:
//   • an empty API page offers a message; a connection is added, tested and
//     picked, and two copies are sent with their number in the body
//   • the result shows the broker's receipt for each copy, and the message is
//     saved, listed and in the history like a request
//   • a production connection asks first, naming it, the queue and the count
//   • RabbitMQ has its own connection form, address and options, without the
//     fields of the other brokers
//   • a variable without a value is named above the parts and stops the send;
//     ⋯ and the method filter have a message's own entries
//   • a phone reaches all of it: no sideways scroll, controls big enough
// Desktop-browser project only.

test.use({ serviceWorkers: 'block' });

let ws = '';
let broker: Server;
let port = 0;
const received: { destination: string; body: string }[] = [];

test.beforeAll(async () => {
  broker = createServer((socket) => {
    let data = '';
    socket.on('error', () => {});
    socket.on('data', (chunk) => {
      data += chunk.toString('utf8');
      for (let end = data.indexOf('\0'); end >= 0; end = data.indexOf('\0')) {
        const frame = data.slice(0, end).replace(/^[\r\n]+/, '').replace(/\r\n/g, '\n');
        data = data.slice(end + 1);
        const [head, ...rest] = frame.split('\n\n');
        const [command, ...lines] = head.split('\n');
        const header = (name: string) => lines.find((l) => l.startsWith(`${name}:`))?.slice(name.length + 1) ?? '';
        if (command === 'CONNECT' || command === 'STOMP') socket.write('CONNECTED\nversion:1.2\nheart-beat:0,0\n\n\0');
        if (command === 'SEND') received.push({ destination: header('destination'), body: rest.join('\n\n') });
        if (header('receipt')) socket.write(`RECEIPT\nreceipt-id:${header('receipt')}\n\n\0`);
      }
    });
  });
  await new Promise<void>((done) => broker.listen(0, '127.0.0.1', done));
  port = (broker.address() as AddressInfo).port;
  const { ctx, base } = await apiCtx();
  ws = await seedWorkspace(ctx, base);
  // The broker is on this machine; the network guard blocks that by default.
  expect((await ctx.patch(`${base}/api/v1/workspaces/${ws}`, { data: { settings: { api_client: { allow_local: true } } } })).ok()).toBeTruthy();
  await ctx.dispose();
});
test.afterAll(() => { broker?.close(); });

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_right_open', '0');
    localStorage.setItem('otto_rail_expanded', '0');
  }, ws);
});

const send = (page: Page) => page.getByRole('button', { name: 'Send', exact: true }).click();

test('a message is written, sent twice, saved, and asks first on production', async ({ page }) => {
  // Requests of every workspace are listed; this case starts with none.
  const lists = /\/api-client\/(?:collections|requests\/summaries|history\/summaries)$/;
  await page.route(lists, (r) => r.fulfill({ json: [] }));
  await openPage(page, 'api');
  await page.getByRole('button', { name: 'Send a message to Kafka, SQS, RabbitMQ or ActiveMQ' }).click();
  await page.getByLabel('Broker', { exact: true }).selectOption('activemq');

  // Nothing is chosen yet: said here, nothing leaves.
  await send(page);
  await expect(page.getByTestId('message-result')).toContainText('Choose the ActiveMQ connection first');

  // Add the connection from where it is picked.
  await page.getByRole('button', { name: 'Connection', exact: true }).click();
  await page.getByRole('menuitem', { name: 'New connection…' }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Name', { exact: true }).fill('Local broker');
  await dialog.getByLabel('Hosts', { exact: true }).fill('127.0.0.1');
  await dialog.getByLabel('STOMP port', { exact: true }).fill(String(port));
  await dialog.getByRole('button', { name: 'Test', exact: true }).click();
  await expect(dialog).toContainText('Connected to ActiveMQ and signed in');
  await dialog.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(dialog.getByRole('button', { name: 'Test Local broker' })).toBeVisible();
  await dialog.getByRole('button', { name: 'Close', exact: true }).last().click();

  // Pick it, name the queue, write the body.
  await page.getByRole('button', { name: 'Connection', exact: true }).click();
  await page.getByRole('menuitemcheckbox', { name: /Local broker/ }).click();
  await page.getByLabel('Queue', { exact: true }).fill('orders');
  const editor = page.getByTestId('message-editor');
  await editor.getByLabel('Format', { exact: true }).selectOption('text');
  await editor.locator('.cm-content').fill('order {{$index}}');
  await editor.getByLabel('Copies', { exact: true }).fill('2');
  await expectNoHorizontalOverflow(page);
  await send(page);
  const result = page.getByTestId('message-result');
  await expect(result).toContainText('ActiveMQ confirmed 2 messages', { timeout: 15_000 });
  await expect(result.locator('tbody tr')).toHaveCount(2);
  await expect(result.locator('tbody tr').first()).toContainText('Receipt');
  expect(received).toHaveLength(2);
  expect(received.map((m) => m.body)).toEqual(['order 1', 'order 2']);
  expect(received[0].destination).toContain('orders');

  // Saved like a request, and found again after a reload.
  await page.getByRole('button', { name: 'Save', exact: true }).click();
  const saved = `Order placed ${ws.slice(-8)}`;
  await dialog.getByLabel('Name', { exact: true }).fill(saved);
  await dialog.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await page.unroute(lists);
  await page.reload();
  await page.getByLabel('Search collections and requests').fill(ws.slice(-8));
  await expect(page.locator('.tree').getByText(saved)).toBeVisible({ timeout: 15_000 });
  await expect(page.getByLabel('Queue', { exact: true })).toHaveValue('orders');

  // The same connection as production asks before every send.
  const { ctx, base } = await apiCtx();
  const url = `${base}/api/v1/workspaces/${ws}/api-client/message-connections`;
  const made = (await (await ctx.get(url)).json()).connections.find((c: { name: string }) => c.name === 'Local broker');
  const changed = await ctx.patch(`${url}/${made.id}`, {
    data: { kind: 'activemq', flavour: 'classic', name: 'Live broker', environment: 'prod', hosts: '127.0.0.1', port, vhost: '', username: '', tls: false },
  });
  expect(changed.ok()).toBeTruthy();
  await ctx.dispose();
  await send(page);
  await expect(dialog).toContainText('Send to production?');
  await expect(dialog).toContainText('Live broker');
  await expect(dialog).toContainText('orders');
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(received).toHaveLength(2);
  await send(page);
  await dialog.getByRole('button', { name: 'Send 2 messages' }).click();
  await expect(result).toContainText('ActiveMQ confirmed 2 messages', { timeout: 15_000 });
  expect(received).toHaveLength(4);
});

/** A new message in the editor, whatever else the page holds. */
async function openMessage(page: Page, broker: string): Promise<void> {
  await openApiEditor(page);
  await page.getByLabel('HTTP method', { exact: true }).selectOption('message');
  await page.getByLabel('Broker', { exact: true }).selectOption(broker);
}

test('RabbitMQ has its own form, address and options', async ({ page }) => {
  await openMessage(page, 'rabbitmq');
  await page.getByRole('button', { name: 'Connection', exact: true }).click();
  await page.getByRole('menuitem', { name: 'New connection…' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('New RabbitMQ connection');
  // ActiveMQ's flavour is not here; the port follows TLS.
  await expect(dialog.getByLabel('Broker', { exact: true })).toHaveCount(0);
  const portField = dialog.getByLabel('Port', { exact: true });
  await expect(portField).toHaveAttribute('placeholder', '5672');
  await dialog.getByRole('switch', { name: 'Use TLS' }).click();
  await expect(portField).toHaveAttribute('placeholder', '5671');
  await dialog.getByRole('button', { name: 'Certificates…' }).click();
  await expect(dialog.getByLabel('Client certificate (PEM)', { exact: true })).toBeVisible();
  await dialog.getByRole('switch', { name: 'Use TLS' }).click();

  await dialog.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(dialog).toContainText('Give the connection a name.');
  await dialog.getByLabel('Name', { exact: true }).fill('Local rabbit');
  await dialog.getByLabel('Hosts', { exact: true }).fill('127.0.0.1');
  // Port 1: nothing listens there, and the test says so in the form.
  await portField.fill('1');
  await dialog.getByLabel('Virtual host', { exact: true }).fill('/shop');
  await dialog.getByLabel('User', { exact: true }).fill('app');
  await dialog.getByLabel('Password', { exact: true }).fill('rabbit-pass');
  await dialog.getByRole('button', { name: 'Test', exact: true }).click();
  await expect(dialog.locator('.problem')).toContainText('127.0.0.1:1', { timeout: 15_000 });
  await dialog.getByRole('button', { name: 'Save', exact: true }).click();

  // Saved: the password is a Keychain item now, never shown again.
  await dialog.getByRole('button', { name: 'Edit Local rabbit' }).click();
  await expect(dialog.getByLabel('Virtual host', { exact: true })).toHaveValue('/shop');
  await expect(dialog).toContainText('Stored in the Keychain');
  await expect(dialog.getByLabel('Password', { exact: true })).toHaveCount(0);
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  await dialog.getByRole('button', { name: 'Close', exact: true }).last().click();
  await expect(dialog).toHaveCount(0);

  await page.getByRole('button', { name: 'Connection', exact: true }).click();
  await page.getByRole('menuitemcheckbox', { name: /Local rabbit/ }).click();
  await expect(page.getByLabel('Queue', { exact: true })).toBeVisible();
  await page.getByLabel('Exchange', { exact: true }).fill('shop');
  await expect(page.getByLabel('Queue', { exact: true })).toHaveCount(0);
  await page.getByLabel('Routing key', { exact: true }).fill('order.new');

  const editor = page.getByTestId('message-editor');
  await expect(editor.getByLabel('Arrives as', { exact: true })).toHaveCount(0);
  await editor.getByRole('tab', { name: /Options/ }).click();
  await expect(editor.getByRole('switch', { name: 'Persistent' })).toBeChecked();
  await expect(editor.getByRole('switch', { name: 'Must reach a queue' })).toBeChecked();
  await expect(editor.getByLabel('Expires after (ms)', { exact: true })).toBeVisible();
  await editor.getByRole('button', { name: 'More properties' }).click();
  await expect(editor.getByLabel('Correlation ID', { exact: true })).toBeVisible();

  // Not reached: an error that says nothing was sent.
  await send(page);
  await expect(page.getByTestId('message-result')).toContainText('not sent', { timeout: 15_000 });
});

test('a missing variable stops a message, and the menus know what a message is', async ({ page }) => {
  await openMessage(page, 'rabbitmq');
  await page.getByLabel('Queue', { exact: true }).fill('orders.{{region_code}}');
  // One line, in the message's own words, and it can be set right there.
  const line = page.getByTestId('missing-variable');
  await expect(line).toHaveCount(1);
  await expect(line).toContainText('region_code has no value, so the message can’t be sent.');
  await line.getByLabel('Value of region_code').fill('eu');
  await line.getByRole('button', { name: 'Set', exact: true }).click();
  await expect(line).toHaveCount(0);

  // ⋯ offers the connections where a request has curl, code and cookies.
  await page.getByRole('button', { name: 'More request actions' }).click();
  await expect(page.getByRole('menuitem', { name: 'Message connections…' })).toBeVisible();
  for (const name of ['Copy as curl', 'Generate code…', 'Import from curl…', 'Cookie jar…']) {
    await expect(page.getByRole('menuitem', { name, exact: true })).toHaveCount(0);
  }
  await page.getByRole('menuitem', { name: /^Variables used/ }).click();
  await expect(page.getByRole('menuitem', { name: /region_code/ })).toBeVisible();
  await page.keyboard.press('Escape');

  // The list can show the messages of one broker.
  const { ctx, base } = await apiCtx();
  const own = (name: string) => `${name} ${ws.slice(-8)}`;
  for (const [name, method, url] of [['Stock changed', 'SQS', 'sqs://none/stock'], ['List stock', 'GET', 'https://api.example.com/stock']]) {
    expect((await ctx.post(`${base}/api/v1/workspaces/${ws}/api-client/requests`, { data: { name: own(name), method, url } })).ok()).toBeTruthy();
  }
  await ctx.dispose();
  await page.reload();
  await page.getByLabel('Search collections and requests').fill(ws.slice(-8));
  const tree = page.locator('.tree');
  await expect(tree.getByText(own('List stock'))).toBeVisible({ timeout: 15_000 });
  await page.getByRole('button', { name: 'Filter by method' }).click();
  await page.getByRole('menuitemcheckbox', { name: 'SQS messages' }).click();
  await expect(tree.getByText(own('List stock'))).toHaveCount(0);
  await expect(tree.getByText(own('Stock changed'))).toBeVisible();
  await page.getByRole('button', { name: 'Show all methods' }).click();
  await expect(tree.getByText(own('List stock'))).toBeVisible();
});

test('phone: a message and its connection form fit, with controls to tap', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await openMessage(page, 'rabbitmq');
  await expectNoHorizontalOverflow(page);
  // Beside the title, the environment is whole and big enough to tap.
  const environment = page.getByRole('button', { name: 'Environment: No environment' });
  for (const width of [390, 360]) {
    await page.setViewportSize({ width, height: 844 });
    expect(await environment.locator('.env-v').evaluate((el) => el.scrollWidth - el.clientWidth), `cut off at ${width}`).toBeLessThanOrEqual(0);
    expect(Math.round((await environment.boundingBox())!.height)).toBeGreaterThanOrEqual(44);
    await expect(page.getByTestId('page-header').getByRole('button', { name: 'More actions', exact: true })).toBeInViewport();
    await expectNoHorizontalOverflow(page);
  }
  await page.setViewportSize({ width: 390, height: 844 });
  const height = async (label: string) => (await page.getByLabel(label, { exact: true }).boundingBox())!.height;
  for (const label of ['Broker', 'Exchange', 'Queue']) expect(Math.round(await height(label)), label).toBeGreaterThanOrEqual(44);
  await page.getByLabel('Queue', { exact: true }).fill('a.queue.with.a.long.name.that.would.push.the.page.sideways.if.it.could');
  await expectNoHorizontalOverflow(page);
  const editor = page.getByTestId('message-editor');
  await editor.getByRole('tab', { name: /Options/ }).click();
  await expect(editor.getByRole('switch', { name: 'Must reach a queue' })).toBeVisible();
  await expectNoHorizontalOverflow(page);

  await page.getByRole('button', { name: 'Connection', exact: true }).click();
  await expectFullyInViewport(page, page.getByRole('menu'), 'connection menu');
  await page.getByRole('menuitem', { name: 'New connection…' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByLabel('Virtual host', { exact: true })).toBeVisible();
  await expectNoHorizontalOverflow(page);
  for (const label of ['Name', 'Hosts', 'Password']) {
    const box = (await dialog.getByLabel(label, { exact: true }).boundingBox())!;
    expect(Math.round(box.height), label).toBeGreaterThanOrEqual(44);
    expect(box.x + box.width, label).toBeLessThanOrEqual(390);
  }
  // The last field and the buttons are within reach.
  await dialog.getByLabel('Connect through', { exact: true }).scrollIntoViewIfNeeded();
  await expect(dialog.getByLabel('Connect through', { exact: true })).toBeInViewport();
  await expect(dialog.getByRole('button', { name: 'Save', exact: true })).toBeInViewport();
});
