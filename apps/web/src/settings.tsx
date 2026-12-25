"use client";
// Settings: webhooks, API keys, the access token, and this browser's appearance.
import { useState, type ReactNode } from "react";
import { Badge } from "@teamofsilicons/silicon-ui/badge";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { Checkbox } from "@teamofsilicons/silicon-ui/checkbox";
import { ConfirmMorph } from "@teamofsilicons/silicon-ui/confirm-morph";
import { Input } from "@teamofsilicons/silicon-ui/input";
import { api, type ApiKey, type Webhook } from "../lib/api";
import { AccessToken } from "./access-token";
import { refresh, useApi } from "./data";
import { Secret } from "./dialog";
import { Icon } from "./icons";
import { useWorkspace } from "./tabs";
import { useTitle } from "./tab";
import { setTheme, useTheme, type Theme } from "./theme";
import { Ago, ErrorText, Loading, Page, Segmented, useAction } from "./ui";

export function Settings() {
  const ws = useWorkspace();
  const theme = useTheme();
  useTitle("Settings");
  return (
    <Page title="Settings" about={`These belong to ${ws.me.id}.`}>
      <Webhooks />
      <Keys />
      <Setting title="Access token" about="For developing windows and notifications.">
        <AccessToken />
      </Setting>
      <Setting title="Appearance" about="Kept in this browser.">
        <Segmented<Theme> label="Theme" value={theme} options={["system", "light", "dark"]} names={{ system: "System", light: "Light", dark: "Dark" }} onChange={setTheme} />
      </Setting>
    </Page>
  );
}

const Setting = (p: { title: string; about: string; children: ReactNode }) => (
  <section className="setting">
    <div>
      <h2>{p.title}</h2>
      <p>{p.about}</p>
    </div>
    <div className="setting-body">{p.children}</div>
  </section>
);

function Webhooks() {
  const { data: rows, error } = useApi<Webhook[]>("/webhooks");
  const a = useAction();
  const [url, setUrl] = useState("");
  const [made, setMade] = useState<{ id: string; secret: string }>();
  return (
    <Setting title="Webhooks" about="Signed deliveries of notifications to your HTTPS endpoint. Name one as webhook:id among a notification's recipients.">
      {!rows ? (
        <Loading error={error} lines={2} />
      ) : (
        rows.length > 0 && (
          <ul className="rows">
            {rows.map((h) => (
              <Item key={h.id} icon="link" name={h.id} about={h.url} what="webhook" warning="Deliveries to it stop." path={`/webhooks/${h.id}`}>
                <Ago at={h.created_at} />
              </Item>
            ))}
          </ul>
        )
      )}
      {made && <Once text={<>Check deliveries from <code>{made.id}</code> with this signing secret.</>} value={made.secret} />}
      <form
        className="form-line"
        onSubmit={(e) => {
          e.preventDefault();
          a.run(async () => {
            setMade(await api<{ id: string; secret: string }>("/webhooks", "POST", { url: url.trim() }));
            setUrl("");
            await refresh("/webhooks");
          });
        }}
      >
        <Input label="Endpoint" type="url" required pattern="https://.+" title="An address that starts with https://" placeholder="https://example.com/notifications" value={url} onChange={(e) => setUrl(e.currentTarget.value)} />
        <Button type="submit" variant="secondary" loading={a.busy}>
          Add webhook
        </Button>
      </form>
      <ErrorText title="The webhook was not added" message={a.error} />
    </Setting>
  );
}

const SCOPES = { tables: "Read tables and run queries", notifications: "Read notifications" } as const;

function Keys() {
  const { data: rows, error } = useApi<ApiKey[]>("/api-keys");
  const a = useAction();
  const [scopes, setScopes] = useState(["tables"]);
  const [made, setMade] = useState<{ id: string; key: string }>();
  return (
    <Setting title="API keys" about="Let a program read as you, without signing in.">
      {!rows ? (
        <Loading error={error} lines={2} />
      ) : (
        rows.length > 0 && (
          <ul className="rows">
            {rows.map((k) => (
              <Item key={k.id} icon="key" name={k.id} about={k.last_used_at ? <>used <Ago at={k.last_used_at} /></> : "never used"} what="API key" warning="Requests with it fail." path={`/api-keys/${k.id}`}>
                {k.scopes.map((s) => (
                  <Badge key={s} size="sm" tone="info">
                    {s}
                  </Badge>
                ))}
              </Item>
            ))}
          </ul>
        )
      )}
      {made && <Once text={<>This is the key <code>{made.id}</code>.</>} value={made.key} />}
      <form
        className="choices"
        onSubmit={(e) => {
          e.preventDefault();
          a.run(async () => {
            setMade(await api<{ id: string; key: string }>("/api-keys", "POST", { scopes }));
            await refresh("/api-keys");
          });
        }}
      >
        {Object.entries(SCOPES).map(([s, label]) => (
          <Checkbox key={s} label={label} checked={scopes.includes(s)} onCheckedChange={(on) => setScopes((old) => (on ? [...old, s] : old.filter((x) => x !== s)))} />
        ))}
        <Button type="submit" variant="secondary" loading={a.busy} disabled={!scopes.length}>
          Create key
        </Button>
      </form>
      <ErrorText title="The key was not created" message={a.error} />
    </Setting>
  );
}

/** One webhook or key in its list, with a delete that asks first. */
function Item(p: { icon: string; name: string; about: ReactNode; what: string; warning: string; path: string; children: ReactNode }) {
  return (
    <li>
      <div>
        <Icon name={p.icon} />
        <span>
          <code>{p.name}</code> <small>{p.about}</small>
        </span>
        <small className="row">{p.children}</small>
        <ConfirmMorph label="Delete" prompt={p.warning} confirmLabel="Delete" onConfirm={async () => (await api(p.path, "DELETE"), await refresh(p.path.replace(/\/[^/]+$/, "")))} />
      </div>
    </li>
  );
}

const Once = (p: { text: ReactNode; value: string }) => (
  <div className="once">
    <p>{p.text}</p>
    <Secret value={p.value} once />
  </div>
);
