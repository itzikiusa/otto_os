import { createServer } from 'node:net';

// An already-running fixture also answers /health. Refuse a busy slot before
// spawning anything or sending setup requests to that other test run.
export async function checkFixturePort(value: string): Promise<void> {
  const port = Number(value);
  if (!/^\d+$/.test(value) || !Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error('[e2e] OTTO_E2E_PORT must be a TCP port from 1 to 65535');
  }
  const probe = createServer();
  await new Promise<void>((resolve, reject) => {
    probe.once('error', (e: NodeJS.ErrnoException) => {
      if (e.code !== 'EADDRINUSE') return reject(e);
      reject(new Error(`[e2e] OTTO_E2E_PORT=${port} is in use. Choose a free test slot and ports.`));
    });
    probe.listen({ host: '127.0.0.1', port, exclusive: true }, () => {
      probe.close(error => error ? reject(error) : resolve());
    });
  });
}
