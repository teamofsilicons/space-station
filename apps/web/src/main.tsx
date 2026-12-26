"use client";
// The station's front door: the session decides — sign in, a page of another account (offered as a
// switch), or the workspace. While nobody answers it says so and keeps asking.
import { useEffect, useState, useSyncExternalStore } from "react";
import Router from "next/router";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { ButtonLink } from "@teamofsilicons/silicon-ui/button-link";
import { api, signedOut, type ApiError, type Me } from "../lib/api";
import { route } from "../lib/tabs";
import { Mark } from "./icons";
import { later } from "./ui";
import { Workspace } from "./workspace";

/** Whether `/` shows the station or the public site is decided by this cookie (next.config.ts). It says nothing else. */
function remember(me: Me | null) {
  document.cookie = `ss_here=1; Path=/; Max-Age=${me ? 400 * 86_400 : 0}; SameSite=Lax${location.protocol === "https:" ? "; Secure" : ""}`;
  if (!me && location.pathname === "/") location.replace("/"); // signed out: the public site is there now
  return me;
}

/** Who is signed in; null for nobody. Checks that overlap share one request, since the first `/me` fixes the page's account. */
let checking: Promise<Me | null> | undefined;
const whoAmI = () =>
  (checking ??= api<Me>("/me")
    .catch((e: ApiError) => {
      if (e.status === 401) return null;
      throw e;
    })
    .then(remember)
    .finally(() => (checking = undefined)));
if (typeof window !== "undefined") whoAmI().catch(() => {});

const Splash = () => (
  <div className="splash" role="status" aria-label="Opening Space Station">
    <Mark size={28} />
  </div>
);
const Login = later(() => import("./login").then((m) => m.Login), <Splash />);
const LoginButtons = later(() => import("./login").then((m) => m.LoginButtons));

// The tabs own the address. Next's router would first fetch its manifests to resolve the rewrite that led
// here and write the address back, over ours; it stays out of it, and out of back and forward.
Router.ready(() => {
  Router.router!.replace = async () => true;
  Router.beforePopState(() => false);
});

/** The page is the same for everyone: what depends on this browser starts after it. */
const never = () => () => {};
export function Station() {
  return useSyncExternalStore(never, () => true, () => false) ? <Session /> : <Splash />;
}

function Session() {
  const [state, setState] = useState<{ me?: Me | null; error?: ApiError; tries: number }>({ tries: 0 });
  const [checks, setChecks] = useState(0);
  const [path] = useState(() => location.pathname);
  const check = () => setChecks((n) => n + 1);
  useEffect(() => {
    let live = true;
    let again: ReturnType<typeof setTimeout>;
    whoAmI().then(
      (me) => live && setState({ me, tries: 0 }),
      (error: ApiError) =>
        live &&
        setState((old) => {
          // A minute at most between tries, never everybody at the same moment.
          if (error.status !== 409) again = setTimeout(check, Math.min(60_000, 2000 * 2 ** old.tries) * (0.5 + Math.random() / 2));
          return { error, tries: old.tries + 1 };
        }),
    );
    return () => ((live = false), clearTimeout(again));
  }, [checks]);
  useEffect(() => {
    signedOut.addEventListener("signedout", check);
    return () => signedOut.removeEventListener("signedout", check);
  }, []);

  const { me, error } = state;
  if (error?.status === 409)
    return (
      <Notice title="You switched accounts" text="Another window of this browser now uses a different account. Reload to continue with it.">
        <Button onClick={() => location.reload()}>Reload</Button>
      </Notice>
    );
  if (error)
    return (
      <Notice title="Space Station is not answering" text="It may be restarting, or this device may be offline. Nothing is lost, and it is asked again by itself.">
        <Button variant="secondary" onClick={check}>
          Try now
        </Button>
        <ButtonLink variant="ghost" href="/docs">
          Read the docs meanwhile
        </ButtonLink>
      </Notice>
    );
  if (me === undefined) return <Splash />;
  if (!me) return <Login next={location.pathname + location.search + location.hash} />;
  const wanted = route(path)?.actor;
  if (wanted && wanted !== me.uuid)
    return (
      <Notice title="This page belongs to another account" text={`You are signed in as ${me.id}. Choose the page's account to open it; the others stay signed in.`}>
        <LoginButtons next={path} />
        <ButtonLink variant="ghost" href={`/a/${me.uuid}`}>
          {`Go to ${me.id}`}
        </ButtonLink>
      </Notice>
    );
  return <Workspace me={me} path={path} />;
}

function Notice(p: { title: string; text: string; children: React.ReactNode }) {
  return (
    <main className="notice" role="status">
      <Mark size={28} />
      <h1>{p.title}</h1>
      <p>{p.text}</p>
      <div className="row">{p.children}</div>
    </main>
  );
}
