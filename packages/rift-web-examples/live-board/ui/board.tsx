import { useEffect, useMemo, useState } from "react";
import {
  RiftProvider,
  createRiftClient,
  createRiftSocket,
  invalidateQuery,
  useRiftAction,
  useRiftClient,
  useRiftQuery,
  useRiftSocket,
  useRiftWasm,
  type RiftSocket,
} from "@rift/react";
import type { BoardEvent, Task } from "./types.js";
import { instantiate } from "./validate.mjs";

export interface BoardConfig {
  baseUrl: string;
  wsBaseUrl: string;
  tenant: string;
  token: string;
}

export interface CreateTaskInput {
  title: string;
  column: "todo" | "doing" | "done";
}

export function connectBoardSocket(
  config: BoardConfig,
  onEvent: (event: BoardEvent) => void,
): RiftSocket<never> {
  const url = `${config.wsBaseUrl}/ws/${encodeURIComponent(config.tenant)}?token=${encodeURIComponent(config.token)}`;
  return createRiftSocket<BoardEvent, never>(url, {
    reconnect: true,
    onMessage: onEvent,
  });
}

export function LiveBoard({ tenant, token, wsBaseUrl }: Omit<BoardConfig, "baseUrl">) {
  const client = useRiftClient();
  const tasksPath = `/boards/${encodeURIComponent(tenant)}/tasks`;
  const tasks = useRiftQuery(tasksPath, signal => client.get<Task[]>(tasksPath, { signal }));
  const createTask = useRiftAction<CreateTaskInput, Task>(
    input => client.post<Task>(tasksPath, input),
    { invalidateKeys: [tasksPath] },
  );
  const toggleTask = useRiftAction<number, Task>(
    id => client.post<Task>(`${tasksPath}/${id}/toggle`, {}),
    { invalidateKeys: [tasksPath] },
  );
  const wasm = useRiftWasm(instantiate);
  const wsUrl = `${wsBaseUrl}/ws/${encodeURIComponent(tenant)}?token=${encodeURIComponent(token)}`;
  const socket = useRiftSocket<BoardEvent>(wsUrl, { reconnect: true });

  const [title, setTitle] = useState("");
  const [column, setColumn] = useState<CreateTaskInput["column"]>("todo");
  const validation = wasm.exports?.validate_task(title, column);

  useEffect(() => {
    if (socket.lastMessage) {
      invalidateQuery(tasksPath, client);
    }
  }, [socket.lastMessage, tasksPath, client]);

  return (
    <section>
      <header>
        <h1>{tenant} live board</h1>
        <span>Socket: {socket.status}</span>
      </header>
      <form
        onSubmit={async event => {
          event.preventDefault();
          if (!validation?.ok || createTask.isPending) return;
          const res = await createTask.run({ title, column });
          if (res.ok) setTitle("");
        }}
      >
        <input
          value={title}
          onChange={e => setTitle(e.target.value)}
          placeholder="Add a task..."
        />
        <select
          value={column}
          onChange={e => setColumn(e.target.value as CreateTaskInput["column"])}
        >
          <option value="todo">To do</option>
          <option value="doing">Doing</option>
          <option value="done">Done</option>
        </select>
        <button disabled={!validation?.ok || createTask.isPending}>Add task</button>
      </form>
      <p aria-live="polite">
        {wasm.error?.message ?? (validation && !validation.ok ? validation.error : "")}
      </p>
      {tasks.error && <p role="alert">{tasks.error.message}</p>}
      <ul>
        {tasks.data?.map(task => (
          <li key={task.id}>
            <button onClick={() => void toggleTask.run(task.id)}>
              {task.done ? "[x]" : "[ ]"} {task.title} ({task.column})
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}

export function LiveBoardApp(config: BoardConfig) {
  const client = useMemo(
    () => createRiftClient({ baseUrl: config.baseUrl, getToken: () => config.token }),
    [config.baseUrl, config.token],
  );
  return (
    <RiftProvider client={client}>
      <LiveBoard tenant={config.tenant} token={config.token} wsBaseUrl={config.wsBaseUrl} />
    </RiftProvider>
  );
}
