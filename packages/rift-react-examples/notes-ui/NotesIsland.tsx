import { createElement, useState } from "react";
import { createRiftClient, hydrateRiftIslands, RiftProvider, useRiftAction, useRiftClient, useRiftQuery, useRiftWasm } from "@rift/react";
import { instantiate } from "./validate.mjs";

interface Draft { title: string; body: string }
interface Note extends Draft { id: number }

export function NotesIsland({ tenant }: { tenant: string }) {
  const client = useRiftClient();
  const path = "/tenants/" + encodeURIComponent(tenant) + "/notes";
  const notes = useRiftQuery(path, signal => client.get<Note[]>(path, { signal }));
  const save = useRiftAction<Draft, Note>(draft => client.post(path, draft), { invalidateKeys: [path] });
  const wasm = useRiftWasm(instantiate);
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const validation = wasm.exports?.validate_note(title, body);

  return <section>
    <form onSubmit={async event => {
      event.preventDefault();
      if (!validation?.ok || save.isPending) return;
      if ((await save.run({ title, body })).ok) { setTitle(""); setBody(""); }
    }}>
      <fieldset disabled={save.isPending}>
        <label>Title <input value={title} onChange={event => setTitle(event.target.value)} /></label>
        <label>Body <textarea value={body} onChange={event => setBody(event.target.value)} /></label>
        <button disabled={!validation?.ok}>Save note</button>
      </fieldset>
      <p aria-live="polite">{wasm.error?.message ?? (validation && !validation.ok ? validation.error : "")}</p>
      {save.result?.ok === false && <p role="alert">{save.result.error.message}</p>}
    </form>
    {notes.error && <p role="alert">{notes.error.message}</p>}
    <ul>{notes.data?.map(note => <li key={note.id}><h2>{note.title}</h2><p>{note.body}</p></li>)}</ul>
  </section>;
}

const client = createRiftClient({ baseUrl: location.origin });
void hydrateRiftIslands({
  Notes: (props: { tenant: string }) => createElement(RiftProvider, { client }, createElement(NotesIsland, props)),
});
