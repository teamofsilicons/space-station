"use client";
// A window's code beside its live view: the processor and the renderer, earlier versions to load
// into the editors, and publishing a new one. The editor is a textarea over its own highlighting.
import { useRef, useState } from "react";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { Input } from "@teamofsilicons/silicon-ui/input";
import { Select } from "@teamofsilicons/silicon-ui/select";
import { Tabs, TabsList, TabsTrigger } from "@teamofsilicons/silicon-ui/tabs";
import { api, type SpaceWindow, type Version } from "../lib/api";
import { refresh, useApi } from "./data";
import { say } from "./toasts";
import { ago, ErrorText, useAction } from "./ui";

const FILES = { processor: "processor.js", renderer: "renderer.html" } as const;
type File = keyof typeof FILES;

export function Workbench(p: { path: string; window: SpaceWindow }) {
  const versions = useApi<Version[]>(p.path + "/versions").data || [];
  const current = p.window.version;
  const [name, setName] = useState("");
  const [code, setCode] = useState<Record<File, string>>({ processor: current?.processor || "", renderer: current?.renderer || "" });
  const [file, setFile] = useState<File>("processor");
  const a = useAction();
  const publish = async () => {
    // One editor is always hidden, so the browser cannot point at an empty one; say which.
    const empty = (Object.keys(FILES) as File[]).find((f) => !code[f].trim());
    if (empty) {
      setFile(empty);
      throw Error(`${FILES[empty]} is empty.`);
    }
    await api(p.path + "/versions", "POST", { name, ...code });
    await refresh("/windows");
    say({ tone: "ok", text: `Published ${name}` });
    setName("");
  };
  return (
    <form
      className="workbench"
      onSubmit={(e) => {
        e.preventDefault();
        a.run(publish);
      }}
    >
      <div className="workbench-bar">
        <Tabs value={file} onValueChange={(f) => setFile(f as File)}>
          <TabsList aria-label="Files">
            {(Object.keys(FILES) as File[]).map((f) => (
              <TabsTrigger key={f} value={f}>
                {FILES[f]}
              </TabsTrigger>
            ))}
          </TabsList>
        </Tabs>
        {/* Picking a version loads it into the editors; the picker itself stays on its prompt. */}
        {versions.length > 0 && (
          <Select
            label="Versions"
            placeholder="Load one to edit…"
            value=""
            onValueChange={(id) => {
              const v = versions.find((x) => x.id === id);
              if (v) setCode({ processor: v.processor, renderer: v.renderer });
            }}
            options={versions.map((v) => ({ value: v.id, label: `${v.name}${v.name === current?.name ? " (current)" : ""}, ${v.created_by}, ${ago(v.created_at)}` }))}
          />
        )}
      </div>
      {(Object.keys(FILES) as File[]).map((f) => (
        <CodeEditor key={f} label={FILES[f]} value={code[f]} onInput={(text) => setCode((old) => ({ ...old, [f]: text }))} hidden={file !== f} />
      ))}
      <ErrorText title="Not published" message={a.error} />
      <div className="workbench-foot">
        <Input label="New version" required value={name} onChange={(e) => setName(e.currentTarget.value)} placeholder="Its name, such as v2" autoComplete="off" />
        <Button type="submit" loading={a.busy} disabled={!name.trim()}>
          Publish
        </Button>
      </div>
    </form>
  );
}

function CodeEditor(p: { label: string; value: string; onInput: (value: string) => void; hidden?: boolean }) {
  const escaped = p.value.replace(/[&<>]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;" })[c]!);
  const highlighted = escaped.replace(
    /(\/\/[^\n]*|&lt;!--[\s\S]*?--&gt;)|("(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`)|\b(const|let|var|return|export|default|function|async|await|if|else|new|true|false|null|for|of|in|while|import|from)\b|(&lt;\/?[a-zA-Z][\w-]*)/g,
    (m, comment, str, kw, tag) => `<span class="${comment ? "t-c" : str ? "t-s" : kw ? "t-k" : tag ? "t-t" : ""}">${m}</span>`,
  );
  const pre = useRef<HTMLPreElement>(null);
  return (
    <div className="editor" hidden={p.hidden}>
      <pre ref={pre} aria-hidden="true" dangerouslySetInnerHTML={{ __html: highlighted + "\n" }} />
      <textarea
        aria-label={p.label}
        spellCheck={false}
        value={p.value}
        onChange={(e) => p.onInput(e.currentTarget.value)}
        onScroll={(e) => {
          pre.current!.scrollTop = e.currentTarget.scrollTop;
          pre.current!.scrollLeft = e.currentTarget.scrollLeft;
        }}
        onKeyDown={(e) => {
          if (e.key !== "Tab") return;
          e.preventDefault();
          const t = e.currentTarget;
          t.setRangeText("  ", t.selectionStart, t.selectionEnd, "end");
          p.onInput(t.value);
        }}
      />
    </div>
  );
}
