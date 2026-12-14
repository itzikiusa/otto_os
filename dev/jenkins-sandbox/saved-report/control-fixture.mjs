// Offline contract rehearsal only. No executable, repository, report path
// or network endpoint is accepted. All state belongs to this invocation.
import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';

const jobs = new Map();
const emit = value => process.stdout.write(JSON.stringify({ fixture: true, ...value }) + '\n');
const valid = s => typeof s === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(s);
function receive(command) {
  if (command?.action === 'start') {
    const { revision, projects, scenario = 'complete' } = command;
    if (!valid(revision) || !Array.isArray(projects) || !projects.length ||
        !projects.every(valid) || new Set(projects).size !== projects.length ||
        !['complete', 'partial', 'delayed'].includes(scenario)) throw new Error('invalid_start');
    const id = randomUUID();
    const job = { id, revision, projects, scenario, status: 'queued', completed: 0, result: null };
    const record = { job, timer: null };
    jobs.set(id, record);
    const tick = () => {
      if (job.status === 'queued') job.status = 'running';
      else if (job.status !== 'running') return;
      else {
        job.completed++;
        if (job.completed === projects.length) {
          job.status = scenario === 'partial' ? 'partial' : 'finished';
          job.result = { synthetic: true, jobId: id, revision, projects };
          return;
        }
      }
      record.timer = setTimeout(tick, scenario === 'delayed' ? 1500 : 20);
    };
    record.timer = setTimeout(tick, 10);
    return job;
  }
  if (!['status', 'cancel', 'timeout'].includes(command?.action)) throw new Error('unknown_action');
  const record = jobs.get(command.id);
  if (!record) throw new Error('unknown_job');
  const { job } = record;
  if (command.action !== 'status' && ['queued', 'running'].includes(job.status)) {
    clearTimeout(record.timer);
    job.status = command.action === 'cancel' ? 'cancelled' : 'timed_out';
  }
  return job;
}

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
for await (const line of lines) {
  try {
    emit(receive(JSON.parse(line)));
  } catch (error) {
    const reason = error instanceof SyntaxError ? 'invalid_json' : error.message;
    console.error('Fixture request rejected · ' + reason);
    emit({ error: reason });
  }
}
for (const record of jobs.values()) clearTimeout(record.timer);
