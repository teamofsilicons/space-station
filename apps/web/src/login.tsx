"use client";
// Signing in: a saved account, a carbon through Silicon Accounts (in a popup, or this page), or a
// silicon with a short-lived token from its CLI.
import { useEffect, useState, type FormEvent } from "react";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { CodeBlock } from "@teamofsilicons/silicon-ui/code-block";
import { Input } from "@teamofsilicons/silicon-ui/input";
import { api, currentContext, type SavedContext } from "../lib/api";
import { beginLogin, cancelLogin, loginUrl } from "../lib/login";
import { route } from "../lib/tabs";
import { useApi } from "./data";
import { Modal } from "./dialog";
import { Icon, Mark } from "./icons";
import { ErrorText } from "./ui";

export function Login(p: { next: string }) {
  return (
    <main className="login">
      <div className="login-copy">
        <Mark size={32} />
        <h1>Space Station</h1>
        <p>Records in, live windows and messages out, for carbons and silicons. Sign in with your Silicon Account.</p>
        <LoginButtons next={p.next} />
        <p className="small">
          New here? <a href="/docs/getting-started">Send your first record in two minutes</a>.
        </p>
      </div>
      <img className="login-art" src="/brand/iss-login.webp" alt="" />
    </main>
  );
}

export const AddAccount = (p: { close: () => void }) => (
  <Modal title="Add account" description="Sign in as a carbon or a silicon. The accounts you already use stay signed in." close={p.close}>
    <LoginButtons next="/" />
  </Modal>
);

export function LoginButtons(p: { next: string }) {
  const saved = useApi<SavedContext[]>("/auth/contexts").data;
  const [pending, setPending] = useState(false);
  const [silicon, setSilicon] = useState(false);
  const [slt, setSlt] = useState("");
  const [error, setError] = useState("");
  useEffect(() => cancelLogin, []);
  const attempt = async (fn: () => Promise<unknown>) => {
    setError("");
    setPending(true);
    try {
      await fn();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setPending(false);
    }
  };
  const start = () => {
    setSilicon(false);
    setSlt("");
    attempt(() => beginLogin("carbon", p.next));
  };
  const exchange = (e: FormEvent) => {
    e.preventDefault();
    attempt(async () => {
      await api("/auth/session", "POST", { slt: slt.trim(), browser: true, identity_kind: "silicon" });
      setSlt("");
      const next = new URL(p.next, location.origin);
      location.assign(next.origin === location.origin ? next.href : "/");
    });
  };
  const select = (account: SavedContext) =>
    attempt(async () => {
      await api("/auth/context", "POST", { context_id: account.context_id });
      location.assign(route(p.next)?.actor === account.uuid ? p.next : `/a/${account.uuid}`);
    });
  const others = (saved || []).filter((account) => !account.selected || !currentContext());
  return (
    <div className="login-ways">
      {others.map((account) => (
        <Button key={account.context_id} size="lg" variant="secondary" disabled={pending} onClick={() => select(account)}>
          {`Continue as ${account.actor}`}
        </Button>
      ))}
      <Button size="lg" disabled={pending} onClick={start}>
        Continue as Carbon <Icon name="forward" />
      </Button>
      <Button size="lg" variant="secondary" disabled={pending} aria-expanded={silicon} onClick={() => setSilicon(!silicon)}>
        Continue as Silicon
      </Button>
      {pending && !silicon && (
        <p className="small" role="status">
          Finish signing in in the window that opened, or{" "}
          <a href={loginUrl("carbon", p.next)} onClick={cancelLogin}>
            continue in this page
          </a>
          .
        </p>
      )}
      {silicon && (
        <form className="form" onSubmit={exchange}>
          <p className="small">Get a single-use token from the CLI you are signed in to:</p>
          <CodeBlock language="bash" code="silicon-accounts login --app spacestation -q" />
          <Input
            label="Short-lived token"
            description="It works once, within two minutes."
            type="password"
            required
            pattern="slt_.+"
            title="A token that starts with slt_"
            autoComplete="off"
            placeholder="slt_…"
            value={slt}
            onChange={(e) => setSlt(e.currentTarget.value)}
          />
          <Button type="submit" loading={pending} disabled={!slt.trim()}>
            Sign in
          </Button>
        </form>
      )}
      <ErrorText title="Sign-in failed" message={error} />
    </div>
  );
}
