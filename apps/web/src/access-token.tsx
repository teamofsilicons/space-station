"use client";
// The account's access token: what mission control runs queries with while a window is being developed.
import { ConfirmMorph } from "@teamofsilicons/silicon-ui/confirm-morph";
import { api } from "../lib/api";
import { refresh, useApi } from "./data";
import { Secret } from "./dialog";
import { Icon } from "./icons";
import { Ago, Loading } from "./ui";

export function AccessToken() {
  const token = useApi<{ token: string; last_used_at: string | null }>("/access-token");
  return (
    <div className="token">
      <p className="small">
        Runs your queries while an agent or a developer builds a window. It acts as your account: keep it in <code>.env</code>, never in a window&apos;s code.
      </p>
      {token.data ? <Secret value={token.data.token} /> : <Loading error={token.error} lines={2} />}
      {token.data && (
        <div className="row">
          <ConfirmMorph
            label="Rotate"
            icon={<Icon name="reload" />}
            prompt="Everything that uses the current token stops working."
            confirmLabel="Rotate"
            doneLabel="Rotated"
            errorLabel="Not rotated"
            onConfirm={async () => (await api("/access-token/rotate", "POST"), await refresh("/access-token"))}
          />
          <small>
            Last used <Ago at={token.data.last_used_at} />
          </small>
        </div>
      )}
    </div>
  );
}
