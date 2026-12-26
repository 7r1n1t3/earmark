// The files on their way. It is not part of a page, so that uploads go on
// while the user looks at others.
import { errorCode } from '$lib/api/client';
import { uploadFile, UploadFailed } from './upload';

export interface Job {
  key: number;
  group: string;
  file: File;
  state: 'waiting' | 'sending' | 'failed';
  /** 0 to 1. */
  progress: number;
  error: string | null;
  /** What a retry takes up again; null for a fresh start. */
  upload: string | null;
  /** The last chunk went out, so the item may exist already. */
  sent: boolean;
}

/** `stored` counts the items made, for pages to load them again. */
export const uploads = $state<{ jobs: Job[]; stored: number }>({ jobs: [], stored: 0 });

let next = 0;
let working = false;

export function addFiles(group: string, files: Iterable<File>) {
  for (const file of files) {
    uploads.jobs.push({
      key: next++,
      group,
      file,
      state: 'waiting',
      progress: 0,
      error: null,
      upload: null,
      sent: false
    });
  }
  work();
}

export function retry(job: Job) {
  job.state = 'waiting';
  job.error = null;
  work();
}

export function dismiss(job: Job) {
  uploads.jobs = uploads.jobs.filter((other) => other.key !== job.key);
}

/** One file at a time. */
async function work() {
  if (working) return;
  working = true;
  let job: Job | undefined;
  while ((job = uploads.jobs.find((j) => j.state === 'waiting'))) {
    const current = job;
    current.state = 'sending';
    try {
      await uploadFile(current.group, current.file, {
        upload: current.upload,
        sent: current.sent,
        onProgress: (sent, size) => (current.progress = size ? sent / size : 0)
      });
      dismiss(current);
      uploads.stored++;
    } catch (thrown) {
      current.state = 'failed';
      current.error = errorCode(thrown);
      const failed = thrown instanceof UploadFailed ? thrown : null;
      current.upload = failed?.upload ?? null;
      current.sent = failed?.sent ?? false;
    }
  }
  working = false;
}
