// Runs the jobs that a rift-ui app starts with `app.Command.Start`, for each JavaScript host.

/**
 * - `run(id, request, { progress, signal })`: does the job and returns its result as a string, or a
 *   promise of it. An error that it throws is the error of the job. `progress(text)` sends a text
 *   to the app, and `signal` (an AbortSignal, such as `fetch` takes) tells that the job was stopped.
 * - `send(kind, id, text)`: gives an event to the app. `app.job_event` has the kinds.
 *
 * The app gets no event from a job after it stopped the job or started another with the same id.
 */
export function createJobs(run, send) {
  const running = new Map(); // id -> AbortController

  function stop(id) {
    running.get(id)?.abort();
    running.delete(id);
  }

  async function start(id, request) {
    stop(id);
    const job = new AbortController();
    running.set(id, job);
    const isCurrent = () => running.get(id) === job;
    const progress = (text) => {
      if (isCurrent()) send("progress", id, String(text));
    };
    // The app gets no event while it still handles the one that started the job.
    await null;
    if (!isCurrent()) return;
    let kind = "done";
    let text;
    try {
      if (!run) throw new Error(`this page runs no jobs, so \`${id}\` cannot start`);
      text = String((await run(id, request, { progress, signal: job.signal })) ?? "");
    } catch (e) {
      kind = "failed";
      text = e instanceof Error ? e.message : String(e);
    }
    if (!isCurrent()) return;
    running.delete(id);
    send(kind, id, text);
  }

  /** Runs a `start` or `stop` command, and tells whether it was one. */
  function runCommand(cmd) {
    if (cmd.op === "start") start(cmd.id, cmd.request);
    else if (cmd.op === "stop") stop(cmd.id);
    else return false;
    return true;
  }

  return {
    runCommand,
    stopAll() {
      for (const id of [...running.keys()]) stop(id);
    },
  };
}
